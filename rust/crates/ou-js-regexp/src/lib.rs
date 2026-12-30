//! JavaScript's regular expressions, for the patterns the server and its probes match themselves:
//! those that people write into rules, and those of what OneUptime once was in TypeScript.
//!
//! The time a match takes grows with the text alone. `regex-automata` runs what an automaton can,
//! and what looks around or refers back to a group may do so much work for a text, and is given up
//! after it. The patterns of a script are not among them: the engine that runs scripts has its own.

mod automaton;
mod backtrack;
mod case;
mod class;
mod linear;
mod tries;
mod visits;
mod walk;

use automaton::{Automaton, Reading};
use backtrack::BacktrackRegex;
use linear::{char_after, LinearReader};
use ou_js_values::utf16::utf16_len;
use parking_lot::Mutex;
use regex_automata::nfa::thompson::WhichCaptures;
use regex_automata::{Anchored, Input};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::ops::Range;
use std::sync::{Arc, OnceLock, Weak};
use visits::Visits;
use walk::{Walker, Walking};

/// Why a pattern does not compile, or why its matches in a text are not told.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    /// It is not a regular expression: why, in JavaScript's words.
    #[error("{0}")]
    Syntax(String),
    /// Its matches in this text take more work to find than they may.
    #[error("Finding the matches of the pattern in this text takes too long")]
    TooMuchWork,
}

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

/// How much memory each byte of a pattern takes at most in what was read of it, beside the few
/// megabytes an automaton may take.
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
    /// choices, and `regex-automata` stops there. `linear` finds the matches of such a one.
    repeats_nothing: bool,
    /// The same for what the groups captured, and when a repetition can leave out a group: JavaScript
    /// forgets then what it captured, and `regex-automata` keeps it.
    repeats_groups: bool,
}

impl Automata {
    /// Looks for matches in one text.
    fn search(&self) -> Search<'_> {
        let many = self.many_groups.as_ref();
        Search {
            automata: self,
            regex: self.regex.reading(),
            finds: many.map(|many| many.finds.reading()),
            walking: None,
        }
    }
}

/// An expression that is looked for in one text. What its automata worked out for a match is there
/// for the next one.
struct Search<'a> {
    automata: &'a Automata,
    regex: Reading<'a>,
    /// The expression without its groups, when it has many.
    finds: Option<Reading<'a>>,
    walking: Option<Walking<'a>>,
}

impl Search<'_> {
    /// Where the first match from `from` on is, or only one that starts there when `anchored`.
    fn find(
        &mut self,
        text: &str,
        from: usize,
        anchored: bool,
        visits: &mut Visits,
    ) -> Result<Option<(usize, usize)>, PatternError> {
        let automata = self.automata;
        let many = automata.many_groups.as_ref();
        let regex = many.map_or(&automata.regex, |many| &many.finds);
        let reading = self.finds.as_mut().unwrap_or(&mut self.regex);
        let mut find = || {
            let found = reading.find(&searched(text, from..text.len(), anchored));
            found.map(|found| (found.start(), found.end()))
        };
        if visits.in_one_go(regex.steps(), text.len() - from) {
            return Ok(find());
        }
        let walker = automata.walker.get_or_init(|| automata.parsed.walker());
        if let Some(walker) = walker {
            let walking = self.walking.get_or_insert_with(|| walker.walking());
            return walking.find(text, from, anchored, visits);
        }
        // Only a list of thousands of words has no walker. `regex-automata` reads a text once for
        // all of them, and knows of a match by the longest word's length after it.
        let longest = regex.longest_word().ok_or(PatternError::TooMuchWork)?;
        let found = find();
        let read = found.map_or(text.len(), |(_, end)| text.len().min(end + longest));
        visits.spend_on_reading(read - from)?;
        Ok(found)
    }

    /// The same match, and where its groups are.
    fn groups(
        &mut self,
        text: &str,
        from: usize,
        anchored: bool,
        visits: &mut Visits,
    ) -> Result<Option<MatchGroups>, PatternError> {
        let automata = self.automata;
        let steps = automata.regex.steps();
        // `regex-automata` says where a match starts, and then only the reader what is JavaScript's.
        let is_ours = automata.repeats_nothing || automata.repeats_groups;
        let in_one_go = !is_ours && automata.many_groups.is_none();
        if in_one_go && visits.in_one_go(steps, text.len() - from) {
            return Ok(self.known_groups(text, from..text.len(), anchored));
        }
        let Some((start, end)) = self.find(text, from, anchored, visits)? else {
            return Ok(None);
        };
        if automata.parsed.group_count == 0 && !automata.repeats_nothing {
            return Ok(Some(vec![Some((start, end))]));
        }
        let many = automata.many_groups.as_ref();
        let is_long = many.is_some_and(|many| end - start >= many.long);
        if !is_ours && !is_long && visits.in_one_go(steps, end - start) {
            return Ok(self.known_groups(text, start..end, true));
        }
        let reader = automata.reader.get_or_init(|| automata.parsed.reader());
        match reader {
            Some(reader) => reader.match_at(text, start, visits),
            // Never run the backtracking fallback under an unbounded `Visits::of_the_server()`
            // budget: always bound backtracking by the text's own step budget.
            None => {
                let mut bounded = Visits::of_text(text);
                automata
                    .parsed
                    .match_within(text, start, true, &mut bounded)
            }
        }
    }

    /// The match in this part of the text and its groups, as `regex-automata` finds them: it does not
    /// know a last group in a part that is there no times.
    fn known_groups(
        &mut self,
        text: &str,
        part: Range<usize>,
        anchored: bool,
    ) -> Option<MatchGroups> {
        let mut groups = self.regex.groups(&searched(text, part, anchored))?;
        groups.resize(self.automata.parsed.group_count + 1, None);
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

/// A JavaScript regular expression.
pub struct JsRegExp {
    source: String,
    /// In the order JavaScript names them.
    flags: String,
    /// The `g` flag: every match is meant, and not the first alone.
    pub global: bool,
    sticky: bool,
    /// The compiled pattern, which every expression of the same pattern and flags shares.
    matcher: Arc<CompiledMatcher>,
}

impl fmt::Debug for JsRegExp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_js_string())
    }
}

/// Where a match and each of the pattern's groups is in a text, in bytes: the whole match first,
/// none for a group that took no part in it.
pub type MatchGroups = Vec<Option<(usize, usize)>>;

/// One match of a pattern in a text.
#[derive(Debug, Clone)]
pub struct RegExpMatch {
    /// Where it starts in the text, in bytes.
    pub byte_start: usize,
    /// Where it ends, in bytes.
    pub byte_end: usize,
    /// Where it starts in UTF-16 code units, as JavaScript counts (`match.index`).
    pub utf16_index: usize,
    /// The whole match, and what each group captured: none for a group that took no part.
    pub groups: Vec<Option<String>>,
    /// What the groups that have a name captured; none when the pattern names no group.
    named_groups: Option<BTreeMap<String, Option<String>>>,
}

impl JsRegExp {
    /// `new RegExp(pattern, flags)`.
    pub fn compile(pattern: &str, flags: &str) -> Result<Arc<Self>, PatternError> {
        let flags = in_order(flags)?;
        let source = if pattern.is_empty() {
            "(?:)".to_string()
        } else {
            pattern.to_string()
        };
        let key = (source.clone(), flags.clone());
        let cached = compiled_regex_cache().lock().get(&key);
        let matcher = match cached {
            Some(matcher) => matcher,
            None => {
                let matcher = Arc::new(compile_matcher(pattern, &flags)?);
                let mut cache = compiled_regex_cache().lock();
                cache.keep(key, Arc::clone(&matcher));
                matcher
            }
        };
        Ok(Arc::new(Self {
            source,
            global: flags.contains('g'),
            sticky: flags.contains('y'),
            flags,
            matcher,
        }))
    }

    /// About how much memory the compiled expression takes.
    pub fn compiled_bytes(&self) -> usize {
        self.matcher.size(&self.source)
    }

    /// The pattern as JavaScript writes it: `/source/flags`.
    pub fn to_js_string(&self) -> String {
        format!("/{}/{}", self.source, self.flags)
    }

    /// Whether it matches in `text`.
    pub fn test(&self, text: &str) -> bool {
        self.match_at(text, 0, self.sticky).is_some()
    }

    /// The first match from `byte_offset` on, or only one that starts there when `anchored`.
    pub fn match_at(&self, text: &str, byte_offset: usize, anchored: bool) -> Option<RegExpMatch> {
        self.match_within(text, byte_offset, anchored, &mut self.visits_of(text))
            .ok()
            .flatten()
    }

    /// What the matches may take in `text`: only those of an expression that is tried one way
    /// after the other could take long.
    fn visits_of(&self, text: &str) -> Visits {
        match self.matcher.as_ref() {
            CompiledMatcher::Automata(_) => Visits::of_the_server(),
            CompiledMatcher::Backtrack(_) => Visits::of_text(text),
        }
    }

    fn match_within(
        &self,
        text: &str,
        byte_offset: usize,
        anchored: bool,
        visits: &mut Visits,
    ) -> Result<Option<RegExpMatch>, PatternError> {
        let groups = self.groups_at(&mut self.search(), text, byte_offset, anchored, visits)?;
        Ok(groups.and_then(|groups| self.match_of(text, &groups, (0, 0))))
    }

    /// The match whose groups are at these places. `counted` is a place at or before it, in bytes
    /// and in UTF-16 code units.
    fn match_of(
        &self,
        text: &str,
        groups: &[Option<(usize, usize)>],
        counted: (usize, usize),
    ) -> Option<RegExpMatch> {
        let (byte_start, byte_end) = groups.first().copied().flatten()?;
        let text_of =
            |group: &Option<(usize, usize)>| group.map(|(start, end)| text[start..end].to_string());
        let named_groups = &self.matcher.parsed().named_groups;
        let named_groups = (!named_groups.is_empty()).then(|| {
            let named = named_groups.iter();
            named
                .map(|(name, place)| (name.clone(), groups.get(*place).and_then(text_of)))
                .collect()
        });
        Some(RegExpMatch {
            byte_start,
            byte_end,
            utf16_index: counted.1 + utf16_len(&text[counted.0..byte_start]),
            groups: groups.iter().map(text_of).collect(),
            named_groups,
        })
    }

    /// Looks for matches in one text; none of an expression that is tried one way after the other.
    fn search(&self) -> Option<Search<'_>> {
        match self.matcher.as_ref() {
            CompiledMatcher::Automata(automata) => Some(automata.search()),
            CompiledMatcher::Backtrack(_) => None,
        }
    }

    /// Where the first match from `byte_offset` on and its groups are, or only a match that starts
    /// there when `anchored`.
    fn groups_at(
        &self,
        search: &mut Option<Search<'_>>,
        text: &str,
        byte_offset: usize,
        anchored: bool,
        visits: &mut Visits,
    ) -> Result<Option<MatchGroups>, PatternError> {
        if byte_offset > text.len() {
            return Ok(None);
        }
        match search {
            Some(search) => search.groups(text, byte_offset, anchored, visits),
            None => {
                let parsed = self.matcher.parsed();
                parsed.match_within(text, byte_offset, anchored, visits)
            }
        }
    }

    /// Where every match is in `text`, in bytes, as `replace` finds them with the `g` flag: from
    /// left to right, none overlapping, an empty one kept and the next search one character on.
    ///
    /// The time it takes grows with the text alone, a pattern's look-aheads and look-behinds
    /// included (`linear`). An error says the matches of a pattern built to take longer
    /// were not all found.
    pub fn match_ranges(&self, text: &str) -> Result<Vec<(usize, usize)>, PatternError> {
        self.match_ranges_up_to(text, usize::MAX)
    }

    /// The first `most` matches of [`Self::match_ranges`]: the ones after them are not looked for.
    pub fn match_ranges_up_to(
        &self,
        text: &str,
        most: usize,
    ) -> Result<Vec<(usize, usize)>, PatternError> {
        let automata = match self.matcher.as_ref() {
            CompiledMatcher::Automata(automata) if !automata.repeats_nothing => Some(automata),
            _ => None,
        };
        let mut ranges = Vec::new();
        let Some(automata) = automata else {
            if let Some(linear) = self.matcher.parsed().linear() {
                return linear.match_ranges(text, most);
            }
            let mut matches = self.matches(text, Visits::of_text(text));
            while ranges.len() < most {
                let Some(found) = matches.next_match()? else {
                    break;
                };
                ranges.push((found.byte_start, found.byte_end));
            }
            return Ok(ranges);
        };
        let mut visits = Visits::of_text(text);
        let mut search = automata.search();
        let mut next = Some(0);
        while let Some(from) = next {
            let Some((start, end)) = search.find(text, from, false, &mut visits)? else {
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
    pub fn first_match(&self, text: &str) -> Result<Option<MatchGroups>, PatternError> {
        let mut visits = Visits::of_text(text);
        let parsed = match self.matcher.as_ref() {
            CompiledMatcher::Automata(automata) if !automata.repeats_groups => {
                return automata.search().groups(text, 0, false, &mut visits);
            }
            matcher => matcher.parsed(),
        };
        match parsed.linear() {
            Some(linear) => linear.first_match(text),
            None => parsed.match_within(text, 0, false, &mut visits),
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

    /// Every match in `text`, from left to right, none overlapping another.
    pub fn find_all(&self, text: &str) -> Vec<RegExpMatch> {
        let mut found = Vec::new();
        let mut matches = self.matches(text, self.visits_of(text));
        loop {
            match matches.next_match() {
                Ok(Some(next)) => found.push(next),
                Ok(None) => return found,
                Err(_) => return Vec::new(),
            }
        }
    }

    fn matches<'a>(&'a self, text: &'a str, visits: Visits) -> Matches<'a> {
        Matches {
            regex: self,
            search: self.search(),
            text,
            next: Some(0),
            counted: (0, 0),
            visits,
        }
    }
}

/// The flags in the order `flags` of JavaScript has them: each is there once, and `u` not with `v`.
fn in_order(given: &str) -> Result<String, PatternError> {
    let known = "dgimsuvy".chars();
    let flags: String = known.filter(|flag| given.contains(*flag)).collect();
    if flags.len() != given.len() || (flags.contains('u') && flags.contains('v')) {
        return Err(PatternError::Syntax(format!(
            "Invalid flags supplied to RegExp constructor '{given}'"
        )));
    }
    Ok(flags)
}

/// Where the match after the one from `start` to `end` is looked for: one character on where that
/// one is empty. None at the text's end.
fn after_match(text: &str, start: usize, end: usize) -> Option<usize> {
    if end > start {
        return Some(end);
    }
    char_after(text, end).map(|c| end + c.len_utf8())
}

/// The matches of an expression in a text, from left to right.
struct Matches<'a> {
    regex: &'a JsRegExp,
    search: Option<Search<'a>>,
    text: &'a str,
    /// Where the next one is looked for, in bytes; none after the last.
    next: Option<usize>,
    /// Where the last one starts, in bytes and in UTF-16 code units.
    counted: (usize, usize),
    visits: Visits,
}

impl Matches<'_> {
    /// The next match, none when there is no more.
    fn next_match(&mut self) -> Result<Option<RegExpMatch>, PatternError> {
        let Some(from) = self.next.take() else {
            return Ok(None);
        };
        let (regex, text) = (self.regex, self.text);
        let (search, visits) = (&mut self.search, &mut self.visits);
        let Some(groups) = regex.groups_at(search, text, from, regex.sticky, visits)? else {
            return Ok(None);
        };
        let found = regex.match_of(text, &groups, self.counted);
        if let Some(found) = &found {
            self.counted = (found.byte_start, found.utf16_index);
            self.next = after_match(text, found.byte_start, found.byte_end);
        }
        Ok(found)
    }
}

/// What `String.prototype.replace` puts in the place of the match `m` in `text`: the template with
/// its `$$`, `$&`, `` $` ``, `$'`, `$1` to `$99` and `$<name>` filled in.
pub fn expand_replacement(template: &str, text: &str, m: &RegExpMatch) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let length = match rest.as_bytes().get(1) {
            Some(b'$') => {
                out.push('$');
                2
            }
            Some(b'&') => {
                out.push_str(&text[m.byte_start..m.byte_end]);
                2
            }
            Some(b'`') => {
                out.push_str(&text[..m.byte_start]);
                2
            }
            Some(b'\'') => {
                out.push_str(&text[m.byte_end..]);
                2
            }
            Some(b'<') => match (&m.named_groups, rest.find('>')) {
                (Some(named), Some(close)) => {
                    let captured = named.get(&rest[2..close]).and_then(Option::as_deref);
                    out.push_str(captured.unwrap_or_default());
                    close + 1
                }
                _ => 0,
            },
            Some(b'0'..=b'9') => match numbered_group(rest, m.groups.len()) {
                Some((group, length)) => {
                    let captured = m.groups.get(group).and_then(Option::as_deref);
                    out.push_str(captured.unwrap_or_default());
                    length
                }
                None => 0,
            },
            _ => 0,
        };
        // A `$` that means nothing stands for itself.
        if length == 0 {
            out.push('$');
        }
        rest = &rest[length.max(1)..];
    }
    out.push_str(rest);
    out
}

/// The group that `$12` or `$1` at the start of `rest` means in a match of so many groups, the
/// whole match counted, and how long that reference is: of two digits when there is such a group.
fn numbered_group(rest: &str, groups: usize) -> Option<(usize, usize)> {
    [3, 2].into_iter().find_map(|length| {
        let number = rest.get(1..length)?;
        let is_number = number.bytes().all(|digit| digit.is_ascii_digit());
        let group = is_number.then(|| number.parse().ok()).flatten()?;
        (1..groups).contains(&group).then_some((group, length))
    })
}

fn compile_matcher(pattern: &str, flags: &str) -> Result<CompiledMatcher, PatternError> {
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
    fn captured(expression: &JsRegExp, text: &str) -> Result<Vec<(usize, String)>, PatternError> {
        let found = expression.match_within(text, 0, false, &mut Visits::of_the_server())?;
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
        let node = include_str!("../tests/fixtures/node_regexp_captures.json");
        let cases: Vec<NodeCase> = serde_json::from_str(node)?;
        let mut read = 0;
        for (pattern, flags, text, _, groups, _) in cases {
            let expression = JsRegExp::compile(&pattern, &flags)?;
            let CompiledMatcher::Automata(_) = expression.matcher.as_ref() else {
                continue;
            };
            let Some(found) = expression.match_at(&text, 0, expression.sticky) else {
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
        let node = include_str!("../tests/fixtures/node_regexp_match_ranges.json");
        let matches: Vec<NodeMatches> = serde_json::from_str(node)?;
        let node = include_str!("../tests/fixtures/node_regexp_captures.json");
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
            let (mut reading, mut walking) = (automata.regex.reading(), walker.walking());
            let name = format!("/{pattern}/{flags} in {text:?}");
            // With a limit and without, from every place, and only there.
            for from in (0..=text.len()).filter(|&from| text.is_char_boundary(from)) {
                for anchored in [false, true] {
                    let searched = searched(&text, from..text.len(), anchored);
                    let found = reading.find(&searched);
                    let found = found.map(|found| (found.start(), found.end()));
                    for mut visits in [Visits::of_the_server(), Visits::of_text(&text)] {
                        let walked = walking.find(&text, from, anchored, &mut visits)?;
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
                let Some((start, end)) = walking.find(&text, from, false, &mut visits)? else {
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

    #[test]
    fn zero_max_repeat_does_not_hang_or_explode_linear_compiler() -> TestResult {
        // Nested {0} quantifiers previously took exponential or large linear work.
        let expr = JsRegExp::compile("((a{100}){100}){0}b", "")?;
        let found = expr.first_match("b")?;
        assert!(found.is_some());
        Ok(())
    }

    #[test]
    fn backtracking_capture_fallback_stays_bounded_when_reader_unavailable() -> TestResult {
        // Large repetition that exceeds the automata reader step budget forces fallback in
        // Search::groups; Visits must still be bounded rather than Visits::unlimited().
        let pattern = format!("{}(a+)+$", "x".repeat(40));
        let expr = JsRegExp::compile(&pattern, "")?;
        let adversarial = format!("{}{}!", "x".repeat(40), "a".repeat(32));
        let result = expr.first_match(&adversarial);
        // Must complete promptly — either Ok(None) or Err(TooMuchWork), never exponential hang.
        assert!(matches!(result, Ok(None) | Err(PatternError::TooMuchWork)));
        Ok(())
    }
}
