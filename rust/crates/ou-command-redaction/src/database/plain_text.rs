//! Plain-text credential phrases, InnoDB dumps, SQL lines, and database output hook.

use super::json_and_redis::*;
use super::*;
use crate::OutputRedaction;
use ou_resource_policy::AiResourceType;

// ---- Credentials in plain text ---------------------------------------------------------------

/// `TEXT_ARGUMENT` (`(?:[^\s"'\]\\]|\\.)+`) from `from`: where the argument ends.
pub(super) fn scan_text_argument(text: &[u16], from: usize) -> usize {
    let mut index = from;
    while let Some(unit) = at(text, index) {
        if unit == BACKSLASH {
            match at(text, index + 1) {
                Some(next) if !is_line_terminator(next) => {
                    index += 2;
                    continue;
                }
                _ => break,
            }
        }
        if is_js_space(unit) || matches!(unit, DQUOTE | SQUOTE | RBRACKET) {
            break;
        }
        index += 1;
    }
    index
}

/// `[^\s\]]+`: a word of a Redis command line.
pub(super) fn skip_bare_word(text: &[u16], from: usize) -> usize {
    skip_while(text, from, |unit| !is_js_space(unit) && unit != RBRACKET)
}

/// `(?:[ \t]+TEXT_ARGUMENT)?` from `from`: where the optional second argument ends.
pub(super) fn optional_second_argument(text: &[u16], from: usize) -> usize {
    let second = skip_space_tab(text, from);
    if second > from {
        let end = scan_text_argument(text, second);
        if end > second {
            return end;
        }
    }
    from
}

/// A match of `PASSWORD_PHRASE_REGEX`: the phrase, the separator and the quoted value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PhraseMatch {
    pub(super) phrase_end: usize,
    pub(super) separator_end: usize,
    pub(super) end: usize,
}

/// The quoted value at `start` (`'(?:[^'\\\n]|\\.|'')*'?`, or the same with double quotes).
pub(super) fn scan_phrase_value(text: &[u16], start: usize, quote: u16) -> usize {
    let mut index = start + 1;
    while let Some(unit) = at(text, index) {
        if unit == BACKSLASH {
            match at(text, index + 1) {
                Some(next) if !is_line_terminator(next) => {
                    index += 2;
                    continue;
                }
                _ => break,
            }
        }
        if unit == quote {
            if at(text, index + 1) == Some(quote) {
                index += 2;
                continue;
            }
            break;
        }
        if unit == LF {
            break;
        }
        index += 1;
    }
    if at(text, index) == Some(quote) {
        index += 1;
    }
    index
}

/// The separator and the value after a phrase ending at `phrase_end`: `\s*=\s*(?:\(\s*)?`, else
/// `\s*\(\s*`, else `\s+`, then a quote. Which one can match is settled by the first unit after
/// the white space, so the white space is read once.
pub(super) fn separator_and_value(text: &[u16], phrase_end: usize) -> Option<PhraseMatch> {
    let gap = skip_js_space(text, phrase_end);
    let value = match at(text, gap) {
        Some(EQUALS) => {
            let after = skip_js_space(text, gap + 1);
            if at(text, after) == Some(LPAREN) {
                skip_js_space(text, after + 1)
            } else {
                after
            }
        }
        Some(LPAREN) => skip_js_space(text, gap + 1),
        _ if gap > phrase_end => gap,
        _ => return None,
    };
    let quote = at(text, value).filter(|&unit| unit == SQUOTE || unit == DQUOTE)?;
    Some(PhraseMatch {
        phrase_end,
        separator_end: value,
        end: scan_phrase_value(text, value, quote),
    })
}

/// After IDENTIFIED ... BY|AS ending at `by_end`: `(?:\s+PASSWORD)?`, then the separator.
pub(super) fn identified_tail(text: &[u16], by_end: usize) -> Option<PhraseMatch> {
    let gap = skip_js_space(text, by_end);
    if gap > by_end {
        if let Some(found) =
            match_ci(text, gap, "PASSWORD").and_then(|end| separator_and_value(text, end))
        {
            return Some(found);
        }
    }
    separator_and_value(text, by_end)
}

pub(super) fn by_or_as(text: &[u16], index: usize) -> Option<usize> {
    match_ci(text, index, "BY").or_else(|| match_ci(text, index, "AS"))
}

/// After IDENTIFIED WITH ending at `with`: `\s+[A-Za-z0-9_$]+\s+(?:BY|AS)`, then the rest. Each
/// piece is read only once the one before it matched, as the regex reads them.
pub(super) fn identified_with_plugin(text: &[u16], with: usize) -> Option<PhraseMatch> {
    let plugin = skip_js_space(text, with);
    if plugin == with {
        return None;
    }
    let plugin_end = skip_while(text, plugin, |unit| is_regex_word(unit) || unit == DOLLAR);
    if plugin_end == plugin {
        return None;
    }
    let by = skip_js_space(text, plugin_end);
    if by == plugin_end {
        return None;
    }
    by_or_as(text, by).and_then(|end| identified_tail(text, end))
}

/// `PASSWORD_PHRASE_REGEX` at `start`: PASSWORD 'x', ENCRYPTED PASSWORD "x", PASSWORD('x'),
/// PASSWORD = 'x', IDENTIFIED BY 'x', IDENTIFIED WITH plugin BY|AS 'x'. Quoted values only, and
/// only after a space, "=" or "(".
pub(super) fn password_phrase_at(text: &[u16], start: usize) -> Option<PhraseMatch> {
    if !starts_word(text, start) {
        return None;
    }

    // IDENTIFIED\s+(?:WITH\s+[A-Za-z0-9_$]+\s+)?(?:BY|AS)(?:\s+PASSWORD)?
    if let Some(identified) = match_ci(text, start, "IDENTIFIED") {
        let gap = skip_js_space(text, identified);
        if gap == identified {
            return None;
        }
        if let Some(found) =
            match_ci(text, gap, "WITH").and_then(|with| identified_with_plugin(text, with))
        {
            return Some(found);
        }
        return by_or_as(text, gap).and_then(|end| identified_tail(text, end));
    }

    // (?:(?:UN)?ENCRYPTED\s+)?PASSWORD
    let encrypted = match_ci(text, start, "UN")
        .and_then(|un| match_ci(text, un, "ENCRYPTED"))
        .or_else(|| match_ci(text, start, "ENCRYPTED"));
    if let Some(encrypted) = encrypted {
        let password = skip_js_space(text, encrypted);
        if password > encrypted {
            if let Some(found) =
                match_ci(text, password, "PASSWORD").and_then(|end| separator_and_value(text, end))
            {
                return Some(found);
            }
        }
    }
    match_ci(text, start, "PASSWORD").and_then(|end| separator_and_value(text, end))
}

/// A match of `REDIS_AUTH_REGEX`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AuthMatch {
    /// `(^|[[("'\t)]|[:=|] )([ \t]*)(auth)([ \t]+)((?:[^"\\\]\n]|\\.)+)`: where each group ends
    /// (the lead starts where the match does).
    Auth {
        lead_end: usize,
        space_end: usize,
        auth_end: usize,
        gap_end: usize,
        end: usize,
    },
    /// `\t[ \t]*`: spaces and tabs no AUTH follows, put back as they were, so the search goes on
    /// after them rather than reading the same run again from each of its tabs.
    Tabs { end: usize },
}

/// `(?:[^"\\\]\n]|\\.)+` from `from`: where AUTH's arguments end.
pub(super) fn scan_auth_arguments(text: &[u16], from: usize) -> usize {
    let mut index = from;
    while let Some(unit) = at(text, index) {
        if unit == BACKSLASH {
            match at(text, index + 1) {
                Some(next) if !is_line_terminator(next) => {
                    index += 2;
                    continue;
                }
                _ => break,
            }
        }
        if matches!(unit, DQUOTE | RBRACKET | LF) {
            break;
        }
        index += 1;
    }
    index
}

/// `([ \t]*)(auth)([ \t]+)(arguments)` after a lead ending at `lead_end`. When no argument
/// follows the spaces and tabs after AUTH, they give their last one back to be the argument.
pub(super) fn auth_after_lead(text: &[u16], lead_end: usize) -> Option<AuthMatch> {
    let space_end = skip_space_tab(text, lead_end);
    let auth_end = match_ci(text, space_end, "auth")?;
    let gap_end = skip_space_tab(text, auth_end);
    if gap_end == auth_end {
        return None;
    }
    let end = scan_auth_arguments(text, gap_end);
    if end > gap_end {
        return Some(AuthMatch::Auth {
            lead_end,
            space_end,
            auth_end,
            gap_end,
            end,
        });
    }
    if gap_end - auth_end >= 2 {
        return Some(AuthMatch::Auth {
            lead_end,
            space_end,
            auth_end,
            gap_end: gap_end - 1,
            end: scan_auth_arguments(text, gap_end - 1),
        });
    }
    None
}

/// `REDIS_AUTH_REGEX` (`gim`) at `start`: AUTH [username] password where a Redis command starts
/// (a line, a quoted field, a list item, after ": ", "= " or "| "); `cmd=auth` in CLIENT LIST
/// names the command only and is left.
pub(super) fn redis_auth_at(text: &[u16], start: usize) -> Option<AuthMatch> {
    let unit = at(text, start);
    let line_start = start == 0 || before(text, start).is_some_and(is_line_terminator);
    let leads = [
        line_start.then_some(start),
        matches!(
            unit,
            Some(LBRACKET | LPAREN | DQUOTE | SQUOTE | TAB | RPAREN)
        )
        .then_some(start + 1),
        (matches!(unit, Some(0x3A | 0x3D | 0x7C)) && at(text, start + 1) == Some(SPACE))
            .then_some(start + 2),
    ];
    if let Some(found) = leads
        .into_iter()
        .flatten()
        .find_map(|lead_end| auth_after_lead(text, lead_end))
    {
        return Some(found);
    }
    (unit == Some(TAB)).then(|| AuthMatch::Tabs {
        end: skip_space_tab(text, start + 1),
    })
}

pub(super) fn auth_match_end(found: AuthMatch) -> usize {
    match found {
        AuthMatch::Auth { end, .. } | AuthMatch::Tabs { end } => end,
    }
}

/// `REDIS_HELLO_AUTH_REGEX` at `start`: `\bhello[ \t]+[^\s\]]+[ \t]+auth[ \t]+`, then the
/// username and the optional password (`gi`). Where the match ends, and where the first argument
/// starts and ends.
pub(super) fn hello_auth_at(text: &[u16], start: usize) -> Option<(usize, (usize, usize))> {
    if !starts_word(text, start) {
        return None;
    }
    // Each piece is read only once the one before it matched, as the regex reads them: a word
    // read ahead after a "hello" no space follows would read "-hello-hello-..." once per hello.
    let hello = match_ci(text, start, "hello")?;
    let version = skip_space_tab(text, hello);
    if version == hello {
        return None;
    }
    let version_end = skip_bare_word(text, version);
    if version_end == version {
        return None;
    }
    let auth = skip_space_tab(text, version_end);
    if auth == version_end {
        return None;
    }
    let auth_end = match_ci(text, auth, "auth")?;
    let first = skip_space_tab(text, auth_end);
    if first == auth_end {
        return None;
    }
    let first_end = scan_text_argument(text, first);
    if first_end == first {
        return None;
    }
    Some((
        optional_second_argument(text, first_end),
        (first, first_end),
    ))
}

/// The arguments of a MIGRATE match.
pub(super) struct MigrateMatch {
    pub(super) auth_start: usize,
    pub(super) auth_end: usize,
    pub(super) first: usize,
    pub(super) first_end: usize,
}

/// `[ \t]+(auth2?)[ \t]+TEXT_ARGUMENT(?:[ \t]+TEXT_ARGUMENT)?` after MIGRATE's words.
pub(super) fn migrate_auth_after(text: &[u16], from: usize) -> Option<(usize, MigrateMatch)> {
    let auth_start = skip_space_tab(text, from);
    if auth_start == from {
        return None;
    }
    let auth = match_ci(text, auth_start, "auth")?;
    let with_two = (at(text, auth) == Some(0x32)).then_some(auth + 1);
    [with_two, Some(auth)]
        .into_iter()
        .flatten()
        .find_map(|auth_end| {
            let first = skip_space_tab(text, auth_end);
            let first_end = scan_text_argument(text, first);
            (first > auth_end && first_end > first).then(|| {
                (
                    optional_second_argument(text, first_end),
                    MigrateMatch {
                        auth_start,
                        auth_end,
                        first,
                        first_end,
                    },
                )
            })
        })
}

/// `REDIS_MIGRATE_AUTH_REGEX` at `start`: MIGRATE host port key|"" db timeout [COPY] [REPLACE]
/// AUTH password | AUTH2 username password; AUTH comes after five to seven words, the fewest
/// first (`{5,7}?`).
pub(super) fn migrate_auth_at(text: &[u16], start: usize) -> Option<(usize, MigrateMatch)> {
    if !starts_word(text, start) {
        return None;
    }
    let mut word_end = match_ci(text, start, "migrate")?;
    for words in 1..=7 {
        let word = skip_space_tab(text, word_end);
        if word == word_end {
            return None;
        }
        let next = skip_bare_word(text, word);
        if next == word {
            return None;
        }
        word_end = next;
        if words >= 5 {
            if let Some(found) = migrate_auth_after(text, word_end) {
                return Some(found);
            }
        }
    }
    None
}

/// `(["']?[ \t]*\r?\n[ \t]*(?:\d+\)[ \t]*)?)["']?` then the value: a redis-cli CONFIG GET reply,
/// `1) "requirepass"` / `2) "value"`. Where the value starts and ends.
pub(super) fn setting_value_on_next_line(text: &[u16], from: usize) -> Option<(usize, usize)> {
    let quote_end = if is_quote(at(text, from)) {
        from + 1
    } else {
        from
    };
    let line_break = skip_space_tab(text, quote_end);
    let next_line = if at(text, line_break) == Some(CR) && at(text, line_break + 1) == Some(LF) {
        line_break + 2
    } else if at(text, line_break) == Some(LF) {
        line_break + 1
    } else {
        return None;
    };
    let item = skip_space_tab(text, next_line);
    let digits_end = skip_while(text, item, is_ascii_digit);
    if digits_end > item && at(text, digits_end) == Some(RPAREN) {
        if let Some(found) = quoted_text_argument(text, skip_space_tab(text, digits_end + 1)) {
            return Some(found);
        }
    }
    quoted_text_argument(text, item)
}

/// `["']?` then `TEXT_ARGUMENT` at `from`.
pub(super) fn quoted_text_argument(text: &[u16], from: usize) -> Option<(usize, usize)> {
    if is_quote(at(text, from)) {
        let end = scan_text_argument(text, from + 1);
        if end > from + 1 {
            return Some((from + 1, end));
        }
    }
    let end = scan_text_argument(text, from);
    (end > from).then_some((from, end))
}

/// `REDIS_CREDENTIAL_SETTING_REGEX` at `start`: requirepass / masterauth (primaryauth on
/// Valkey) and the value after it, on the next line or after spaces (`gi`). Where the match
/// ends, and where the value starts.
pub(super) fn credential_setting_at(text: &[u16], start: usize) -> Option<(usize, usize)> {
    if !starts_word(text, start) {
        return None;
    }
    let name_end = REDIS_CREDENTIAL_SETTINGS
        .iter()
        .find_map(|name| match_ci(text, start, name))?;
    if at(text, name_end).is_some_and(is_regex_word) {
        return None;
    }
    let (value, value_end) = setting_value_on_next_line(text, name_end).or_else(|| {
        let value = skip_space_tab(text, name_end);
        if value == name_end {
            return None;
        }
        quoted_text_argument(text, value)
    })?;
    Some((value_end, value))
}

/// `isMaskedWord`: a quote on each end taken off, the placeholder or a redaction marker.
pub(super) fn is_masked_word(value: &[u16]) -> bool {
    let start = usize::from(is_quote(at(value, 0)));
    let end = if value.len() >= 2 && is_quote(value.last().copied()) {
        value.len() - 1
    } else {
        value.len()
    };
    let bare = part(value, start, end);
    is_placeholder(bare) || starts_with_ascii(bare, "[redacted")
}

/// `maskWord`: a word not already masked becomes the marker, and is counted.
pub(super) fn mask_word(out: &mut Vec<u16>, word: &[u16], count: &mut usize) {
    if word.is_empty() || is_masked_word(word) {
        out.extend_from_slice(word);
    } else {
        *count += 1;
        push_str(out, DATABASE_REDACTED_MARKER);
    }
}

/// `maskWords`: "  user  pass" becomes "  [redacted]  [redacted]", each word masked and the
/// spacing kept.
pub(super) fn mask_words(out: &mut Vec<u16>, words: &[u16], count: &mut usize) {
    let mut index = 0;
    while let Some(unit) = at(words, index) {
        if is_js_space(unit) {
            out.push(unit);
            index += 1;
            continue;
        }
        let end = skip_while(words, index, |unit| !is_js_space(unit));
        mask_word(out, part(words, index, end), count);
        index = end;
    }
}

pub(super) fn mask_secret_phrases(text: &[u16]) -> (Vec<u16>, usize) {
    let mut count = 0;

    let text = replace_matches(
        text,
        |text, start| password_phrase_at(text, start).map(|found| (found.end, found)),
        |out, start, end, found| {
            let value = part(text, found.separator_end, end);
            let quote = at(value, 0);
            let mut body = part(value, 1, value.len());
            if quote.is_some() && body.last().copied() == quote {
                body = part(body, 0, body.len() - 1);
            }
            if body.is_empty() || is_masked_word(body) {
                out.extend_from_slice(part(text, start, end));
                return;
            }
            count += 1;
            out.extend_from_slice(part(text, start, found.separator_end));
            out.extend(quote);
            push_str(out, DATABASE_REDACTED_MARKER);
            out.extend(quote);
        },
    );

    let text = replace_matches(
        &text,
        |text, start| redis_auth_at(text, start).map(|found| (auth_match_end(found), found)),
        |out, start, end, found| {
            let AuthMatch::Auth { gap_end, .. } = found else {
                out.extend_from_slice(part(&text, start, end));
                return;
            };
            let arguments = part(&text, gap_end, end);
            // trimEnd takes off exactly the white space \s matches, and reads the text once.
            let words = trim_end(arguments);
            if words.is_empty() || is_masked_word(words) {
                out.extend_from_slice(part(&text, start, end));
                return;
            }
            count += 1;
            out.extend_from_slice(part(&text, start, gap_end));
            push_str(out, DATABASE_REDACTED_MARKER);
            out.extend_from_slice(part(arguments, words.len(), arguments.len()));
        },
    );

    let text = replace_matches(
        &text,
        hello_auth_at,
        |out, start, end, (first, first_end)| {
            out.extend_from_slice(part(&text, start, first));
            mask_word(out, part(&text, first, first_end), &mut count);
            mask_words(out, part(&text, first_end, end), &mut count);
        },
    );

    let text = replace_matches(&text, migrate_auth_at, |out, start, end, found| {
        out.extend_from_slice(part(&text, start, found.first));
        mask_word(out, part(&text, found.first, found.first_end), &mut count);
        let second = part(&text, found.first_end, end);
        if found.auth_end - found.auth_start == 5 {
            mask_words(out, second, &mut count);
        } else {
            out.extend_from_slice(second);
        }
    });

    let text = replace_matches(&text, credential_setting_at, |out, start, end, value| {
        out.extend_from_slice(part(&text, start, value));
        mask_word(out, part(&text, value, end), &mut count);
    });

    (text, count)
}

/// `INNODB_RECORD_DUMP_REGEX` (`/\blen [0-9]+; hex /`): where the row bytes after the first
/// match on the line start.
pub(super) fn innodb_record_dump_start(line: &[u16]) -> Option<usize> {
    let mut from = 0;
    while let Some(len) = find_ascii(line, from, "len ") {
        if starts_word(line, len) {
            let digits = len + 4;
            let digits_end = skip_while(line, digits, is_ascii_digit);
            if digits_end > digits && starts_at(line, digits_end, "; hex ") {
                return Some(digits_end + 6);
            }
        }
        from = len + 1;
    }
    None
}

/// SHOW ENGINE INNODB STATUS prints the bytes of the rows a deadlocked or waiting transaction
/// locked, one field per line: ` 0: len 4; hex 80000007; asc     ;;`. They are table data (the
/// asc rendering may hold any character, ";" included), so everything after "hex " to the end of
/// the line is masked; the field's number and length stay.
pub(super) fn mask_innodb_record_dumps(text: &[u16]) -> (Vec<u16>, usize) {
    if find_ascii(text, 0, "; hex ").is_none() {
        return (text.to_vec(), 0);
    }
    let mut out = Vec::with_capacity(text.len());
    let mut count = 0;
    for (number, line) in text.split(|&unit| unit == LF).enumerate() {
        if number > 0 {
            out.push(LF);
        }
        let Some(start) = innodb_record_dump_start(line) else {
            out.extend_from_slice(line);
            continue;
        };
        let rest = part(line, start, line.len());
        if rest.is_empty() || starts_with_ascii(rest, DATABASE_REDACTED_MARKER) {
            out.extend_from_slice(line);
            continue;
        }
        count += 1;
        out.extend_from_slice(part(line, 0, start));
        push_str(&mut out, DATABASE_REDACTED_MARKER);
        if find_ascii(rest, 0, "; asc ").is_some() {
            push_str(&mut out, "; asc ");
            push_str(&mut out, DATABASE_REDACTED_MARKER);
        }
        if ends_with_ascii(rest, ";;") {
            push_str(&mut out, ";;");
        } else if ends_with_ascii(rest, ";") {
            push_str(&mut out, ";");
        }
    }
    (out, count)
}

// ---- Statements in plain text ----------------------------------------------------------------

/// Is the keyword at `index` at the start of a field of plain-text output?
pub(super) fn is_field_start(line: &[u16], index: usize) -> bool {
    let mut before_index = index;
    let mut spaces = 0;
    let mut saw_tab = false;
    while let Some(unit) = before(line, before_index).filter(|&unit| unit == SPACE || unit == TAB) {
        saw_tab |= unit == TAB;
        spaces += 1;
        before_index -= 1;
    }
    match before(line, before_index) {
        None => true,
        Some(_) if saw_tab || spaces >= 2 => true,
        Some(unit) => matches!(unit, 0x3A | 0x3D | 0x7C | 0x28 | 0x3E | 0x3B | 0x2C),
    }
}

/// `STRING_PREFIX_REGEX` (`/(?:^|[^A-Za-z0-9_$])(?:[EeBbXxNn]|_[A-Za-z0-9]+)$/`) on the window
/// of text Node tests it on: a literal's prefix, E'', B'', X'', N'' or MySQL's _charset''.
pub(super) fn ends_with_string_prefix(window: &[u16]) -> bool {
    let is_name_unit = |unit: u16| is_regex_word(unit) || unit == DOLLAR;
    let starts_prefix =
        |index: usize| index == 0 || before(window, index).is_some_and(|unit| !is_name_unit(unit));
    let length = window.len();
    if matches!(
        window.last(),
        Some(0x45 | 0x65 | 0x42 | 0x62 | 0x58 | 0x78 | 0x4E | 0x6E)
    ) && starts_prefix(length - 1)
    {
        return true;
    }
    let mut charset = length;
    while charset > 0 && before(window, charset).is_some_and(is_ascii_alphanumeric) {
        charset -= 1;
    }
    charset < length
        && charset > 0
        && before(window, charset) == Some(UNDERSCORE)
        && starts_prefix(charset - 1)
}

/// Could the single quote at `index` open a literal (not an apostrophe inside a word)?
pub(super) fn is_literal_opening(line: &[u16], index: usize) -> bool {
    if !is_word_char(before(line, index)) {
        return true;
    }
    ends_with_string_prefix(part(line, index.saturating_sub(40), index))
}

/// One line of plain-text output: statements normalized, single-quoted literals masked.
pub(super) fn mask_text_line(line: &[u16]) -> (Vec<u16>, usize) {
    let mut out = Vec::with_capacity(line.len());
    let mut count = 0;
    let mut index = 0;
    // Right after a statement a column stop cut short: its next clause continues it.
    let mut after_statement = false;
    // Once a double quote does not close, no later one on the line can (see scan_json_string).
    let mut quotes_are_plain = false;
    let first_word = line.iter().position(|&unit| !is_js_space(unit));

    while let Some(unit) = at(line, index) {
        if unit == DQUOTE && !quotes_are_plain {
            let scan = scan_json_string(line, index);
            // A JSON string (normalized already when it held a statement) or a name.
            if scan.closed {
                out.extend_from_slice(part(line, index, scan.end));
                index = scan.end;
                after_statement = false;
                continue;
            }
            quotes_are_plain = true;
        }

        if unit == SQUOTE && is_literal_opening(line, index) {
            let end = scan_single_quoted(line, index);
            if is_closed(line, index, end, SQUOTE) && is_placeholder(part(line, index + 1, end - 1))
            {
                out.extend_from_slice(part(line, index, end));
            } else {
                push_str(&mut out, "'?'");
                count += 1;
            }
            index = end;
            continue;
        }

        if is_word_start(Some(unit)) && !is_word_char(before(line, index)) {
            let keyword = keyword_at(line, index);
            let keyword = keyword.as_str();
            let starts_statement = (STATEMENT_KEYWORDS.contains(&keyword)
                && is_field_start(line, index))
                || (CONTINUATION_KEYWORDS.contains(&keyword)
                    && (first_word == Some(index)
                        || (after_statement && is_field_start(line, index))));

            if starts_statement {
                let lexed = lex_statement(line, index, true);
                out.extend_from_slice(&lexed.out);
                count += lexed.count;
                index = lexed.end.max(index + 1);
                after_statement = true;
                continue;
            }

            let end = skip_while(line, index + 1, |unit| is_word_char(Some(unit)));
            out.extend_from_slice(part(line, index, end));
            index = end;
            after_statement = false;
            continue;
        }

        out.push(unit);
        index += 1;
    }

    (out, count)
}

pub(super) fn mask_text_lines(text: &[u16]) -> (Vec<u16>, usize) {
    let mut out = Vec::with_capacity(text.len());
    let mut count = 0;
    for (number, line) in text.split(|&unit| unit == LF).enumerate() {
        if number > 0 {
            out.push(LF);
        }
        let (masked, masked_count) = mask_text_line(line);
        out.extend_from_slice(&masked);
        count += masked_count;
    }
    (out, count)
}

// ---- The hook --------------------------------------------------------------------------------

pub(super) type RedactionPass = fn(&[u16]) -> (Vec<u16>, usize);

/// The passes, in order: credentials first, then JSON, then plain text.
pub(super) const REDACTION_PASSES: [RedactionPass; 6] = [
    mask_secret_phrases,
    mask_innodb_record_dumps,
    mask_json_credential_settings,
    mask_redis_command_arrays,
    mask_json_statement_strings,
    mask_text_lines,
];

/// The redacted units as text. Node withheld the whole output when normalizing threw; here
/// normalizing cannot fail, and what would stand for it is output that is not text: never passed
/// on either.
pub(super) fn finish(units: &[u16], count: usize) -> OutputRedaction {
    match String::from_utf16(units) {
        Ok(text) => OutputRedaction {
            text,
            redaction_count: count,
        },
        Err(_) => OutputRedaction {
            text: DATABASE_UNREDACTABLE_OUTPUT.to_string(),
            redaction_count: 1,
        },
    }
}

/// Node's `redactDatabaseOutput`: every statement in a `db` command's output normalized and the
/// credentials and row data database output carries masked. The `db` hook of the resource output
/// redactor; the generic rules run after it.
pub fn redact_database_output(
    _resource_type: AiResourceType,
    _program: &str,
    text: &str,
) -> OutputRedaction {
    if text.is_empty() {
        return OutputRedaction {
            text: String::new(),
            redaction_count: 0,
        };
    }
    let mut units = units_of(text);
    let mut count = 0;
    for pass in REDACTION_PASSES {
        let (masked, masked_count) = pass(&units);
        units = masked;
        count += masked_count;
    }
    finish(&units, count)
}
