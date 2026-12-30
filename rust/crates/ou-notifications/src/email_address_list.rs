//! A field of addresses as nodemailer reads one (`addressparser`), which is how Node reads the
//! To and the From of an email a customer's workflow sends: any number of addresses between
//! commas or semicolons, each with or without a name, with quotes, comments and groups. An `@`
//! inside a quoted name or a comment never becomes the address an email goes to.

use crate::handlebars::is_js_space;

/// One entry of a field of addresses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressEntry {
    /// The name given with the address, or the group's; empty for none.
    pub name: String,
    /// The address; empty when the entry holds none, as a group does.
    pub address: String,
    /// Who is in the group, when the entry is one (`Ops: ann@example.com, bob@example.com;`).
    pub group: Option<Vec<AddressEntry>>,
}

/// The entries of `field`, in the order they are written.
pub fn parse_address_list(field: &str) -> Vec<AddressEntry> {
    let tokens = Tokenizer::default().read(field);
    let mut entries = Vec::new();
    let mut group: Option<(String, Vec<AddressEntry>)> = None;
    let mut from = 0;
    for at in 0..=tokens.len() {
        let separator = tokens.get(at).and_then(Token::operator);
        let is_end = at == tokens.len();
        if !is_end && !matches!(separator, Some(',' | ';' | ':')) {
            continue;
        }
        let words = tokens.get(from..at).unwrap_or_default();
        from = at + 1;
        if separator == Some(':') {
            // A group in a group is read as part of the outer one.
            if group.is_none() {
                group = Some((Parts::of(words).text_joined(), Vec::new()));
            }
            continue;
        }
        if !words.is_empty() {
            let entry = read_entry(words);
            match &mut group {
                Some((_, members)) => members.push(entry),
                None => entries.push(entry),
            }
        }
        if is_end || separator == Some(';') {
            if let Some((name, members)) = group.take() {
                entries.push(AddressEntry {
                    name,
                    address: String::new(),
                    group: Some(merge_name_fragments(members)),
                });
            }
        }
    }
    merge_name_fragments(entries)
}

/// A piece of the field: an operator (`"`, `(`, `)`, `<`, `>`, `,`, `:`, `;`) or a run of text.
#[derive(Debug, Default)]
struct Token {
    is_operator: bool,
    /// The operator, or the text with its escapes undone and its blanks trimmed.
    text: String,
    /// Whether what follows a closing operator follows it without a blank.
    runs_on: bool,
}

impl Token {
    fn operator(&self) -> Option<char> {
        self.text.chars().next().filter(|_| self.is_operator)
    }
}

/// Splits a field into its tokens (`Tokenizer`).
#[derive(Debug, Default)]
struct Tokenizer {
    tokens: Vec<Token>,
    /// The run of text being read.
    run: Option<String>,
    /// What ends the quoted string, comment or angle address being read.
    closer: Option<char>,
    escaped: bool,
    in_domain_literal: bool,
    after_at: bool,
    in_group: bool,
    /// What an angle address or a comment holds open of its own.
    inner: Inner,
}

/// The quoted strings, comments and domain literals inside an angle address, and the comments
/// inside a comment: what would end the outer one does not end it in there.
#[derive(Debug, Default)]
struct Inner {
    quoted: bool,
    comments: usize,
    literal: bool,
    escaped: bool,
}

impl Tokenizer {
    fn read(mut self, field: &str) -> Vec<Token> {
        let mut chars = field.chars().peekable();
        while let Some(c) = chars.next() {
            self.read_char(c, chars.peek().copied());
        }
        self.close_run();
        self.tokens
    }

    fn close_run(&mut self) {
        let text = self.run.take().unwrap_or_default();
        let text = text.trim_matches(is_js_space);
        if !text.is_empty() {
            self.tokens.push(Token {
                text: text.to_string(),
                ..Token::default()
            });
        }
    }

    fn push_operator(&mut self, operator: char, runs_on: bool) {
        self.close_run();
        self.tokens.push(Token {
            is_operator: true,
            text: operator.to_string(),
            runs_on,
        });
        self.inner = Inner::default();
    }

    fn read_char(&mut self, c: char, next: Option<char>) {
        if !self.escaped && self.closer.is_none() {
            // The ":" of an IPv6 address in brackets begins no group. A separator always ends
            // the brackets, so one left open takes no later address with it.
            if !self.in_domain_literal && c == '[' && self.after_at {
                self.in_domain_literal = true;
            } else if self.in_domain_literal && matches!(c, ']' | ',' | ';') {
                self.in_domain_literal = false;
            }
        }
        let mut is_nested = false;
        if self.closer == Some('>') {
            is_nested = self.track_inner(c);
            if !is_nested && c == ';' && self.in_group {
                // The end of a group ends an angle address left open in it.
                self.close_run();
                self.closer = None;
                self.inner = Inner::default();
            }
        } else if self.closer == Some(')') && !self.escaped {
            if c == '(' {
                self.inner.comments += 1;
            } else if c == ')' && self.inner.comments > 0 {
                self.inner.comments -= 1;
                is_nested = true;
            }
        }
        if !self.escaped {
            if self.closer == Some(c) && !is_nested {
                let runs_on =
                    next.is_some_and(|c| !matches!(c, ' ' | '\t' | '\r' | '\n' | ',' | ';'));
                self.push_operator(c, runs_on);
                self.closer = None;
                // A comment does not part the "@" from the "[" after it.
                self.after_at &= c == ')';
                return;
            }
            let opens = matches!(c, '"' | '(' | '<' | ',' | ':' | ';')
                && self.closer.is_none()
                && !(self.in_domain_literal && c == ':');
            if opens {
                self.push_operator(c, false);
                match c {
                    ':' => self.in_group = true,
                    ';' => self.in_group = false,
                    _ => {}
                }
                self.after_at &= c == '(';
                self.closer = match c {
                    '"' => Some('"'),
                    '(' => Some(')'),
                    '<' => Some('>'),
                    _ => None,
                };
                return;
            }
            if c == '\\' && matches!(self.closer, Some('"' | ')')) {
                self.escaped = true;
                return;
            }
        }
        let run = self.run.get_or_insert_default();
        // A line break reads as a space, and any other control character as nothing.
        let c = if c == '\n' { ' ' } else { c };
        if c >= ' ' || c == '\t' {
            run.push(c);
            if self.closer.is_none() && !matches!(c, ' ' | '\t') {
                self.after_at = c == '@';
            }
        }
        self.escaped = false;
    }

    /// Whether `c` is inside something the angle address being read holds (`_trackInner`).
    fn track_inner(&mut self, c: char) -> bool {
        let inner = &mut self.inner;
        if inner.escaped {
            inner.escaped = false;
        } else if (inner.quoted || inner.comments > 0) && c == '\\' {
            inner.escaped = true;
        } else if inner.quoted {
            inner.quoted = c != '"';
        } else if inner.comments > 0 {
            match c {
                '(' => inner.comments += 1,
                ')' => inner.comments -= 1,
                _ => {}
            }
        } else if inner.literal {
            inner.literal = c != ']';
        } else if c == '"' {
            inner.quoted = true;
        } else if c == '(' {
            inner.comments = 1;
        } else if c == '[' && self.after_at {
            inner.literal = true;
        } else {
            if !is_js_space(c) {
                self.after_at = c == '@';
            }
            return false;
        }
        true
    }
}

/// A run of an entry's text outside angle brackets and comments.
#[derive(Debug, Default)]
struct TextRun {
    text: String,
    was_quoted: bool,
    /// Where the `@` after a quoted local part is, when the run is one so far.
    quoted_local_at: Option<usize>,
}

/// What one entry holds: its text, its angle addresses and its comments (`_collectAddressParts`).
#[derive(Debug, Default)]
struct Parts {
    text: Vec<TextRun>,
    addresses: Vec<String>,
    comments: Vec<String>,
    /// Whether the text is a comment, there being no other: it only ever names an address.
    text_is_comment: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Text,
    Address,
    Comment,
}

impl Parts {
    fn of(tokens: &[Token]) -> Self {
        let mut parts = Self::default();
        let mut place = Place::Text;
        let mut in_quotes = false;
        let mut last_is_quoted_only = false;
        let operator_at = |at: Option<usize>| tokens.get(at?).and_then(Token::operator);
        for (at, token) in tokens.iter().enumerate() {
            if let Some(operator) = token.operator() {
                place = match operator {
                    '<' => Place::Address,
                    '(' => Place::Comment,
                    _ => Place::Text,
                };
                in_quotes = operator == '"' && !in_quotes;
                continue;
            }
            let before = operator_at(at.checked_sub(1));
            let runs_on = at > 0 && tokens.get(at - 1).is_some_and(|before| before.runs_on);
            let text = token.text.as_str();
            let starts_at = text.starts_with('@');
            // `""@example.com`: an empty quoted string leaves no text of its own.
            let after_empty_quotes =
                before == Some('"') && runs_on && operator_at(at.checked_sub(2)) == Some('"');
            let last = match place {
                Place::Text => parts.text.last_mut().map(|run| &mut run.text),
                Place::Address => parts.addresses.last_mut(),
                Place::Comment => parts.comments.last_mut(),
            };
            // A comment is a blank: it may stand beside an "@", and joins no two words.
            let joined = last.filter(|last| {
                runs_on && (before != Some(')') || last.ends_with('@') || starts_at)
            });
            if let Some(last) = joined {
                let length = last.len();
                last.push_str(text);
                if place == Place::Text {
                    if let Some(run) = parts.text.last_mut() {
                        run.was_quoted |= in_quotes;
                        if !in_quotes && last_is_quoted_only && starts_at {
                            run.quoted_local_at = Some(length);
                        }
                    }
                    last_is_quoted_only &= in_quotes;
                }
                continue;
            }
            match place {
                Place::Text => {
                    parts.text.push(TextRun {
                        text: text.to_string(),
                        was_quoted: in_quotes || after_empty_quotes,
                        quoted_local_at: (after_empty_quotes && starts_at).then_some(0),
                    });
                    last_is_quoted_only = in_quotes;
                }
                Place::Address => parts.addresses.push(text.to_string()),
                Place::Comment => parts.comments.push(text.to_string()),
            }
        }
        if parts.text.is_empty() && !parts.comments.is_empty() {
            parts.name_from_comments();
            parts.text_is_comment = true;
        }
        parts
    }

    /// The comments become the text, there being none.
    fn name_from_comments(&mut self) {
        self.text = std::mem::take(&mut self.comments)
            .into_iter()
            .map(|text| TextRun {
                text,
                ..TextRun::default()
            })
            .collect();
    }

    fn text_joined(&self) -> String {
        let runs: Vec<&str> = self.text.iter().map(|run| run.text.as_str()).collect();
        runs.join(" ")
    }

    /// The first address written without angle brackets, taken out of the text. None comes out
    /// of a quoted name: `"ann@evil.example" ...` names somebody, and says no address.
    fn take_address_in_text(&mut self) -> Option<String> {
        let found = self.text.iter().enumerate().find_map(|(at, run)| {
            if !run.was_quoted {
                let run = without_blanks_beside_at(&run.text);
                return is_address(&run).then_some((at, run));
            }
            let domain = run.text.get(run.quoted_local_at?..)?;
            is_domain_after_quotes(domain).then(|| (at, with_quoted_local_part(&run.text)))
        });
        if let Some((at, address)) = found {
            self.text.remove(at);
            return Some(address);
        }
        for run in self.text.iter_mut().filter(|run| !run.was_quoted) {
            let collapsed = without_blanks_beside_at(&run.text);
            if let Some((before, address, after)) = loose_address(&collapsed) {
                let before = before.trim_end_matches(is_js_space);
                let after = after.trim_start_matches(is_js_space);
                let around = format!("{before} {after}");
                run.text = around.trim_matches(is_js_space).to_string();
                return Some(address);
            }
        }
        None
    }
}

/// The address and the name one entry holds (`_handleAddress`).
fn read_entry(tokens: &[Token]) -> AddressEntry {
    let mut parts = Parts::of(tokens);
    let mut inner_comments = Vec::new();
    let mut addresses = Vec::new();
    for part in &parts.addresses {
        let (address, comments) = without_comments(part);
        inner_comments.extend(comments);
        if !address.is_empty() {
            addresses.push(address);
        }
    }
    if addresses.is_empty() && !parts.text.is_empty() && !parts.text_is_comment {
        addresses.extend(parts.take_address_in_text());
    }
    if parts.text.is_empty() && !parts.comments.is_empty() {
        parts.name_from_comments();
    }
    let has_quoted_text = parts.text.iter().any(|run| run.was_quoted);
    let mut addresses = addresses.into_iter();
    let mut address = addresses.next().unwrap_or_default();
    // The first address is the entry's, and any other a part of its name.
    let texts = parts.text.into_iter().map(|run| run.text);
    let mut name = texts.chain(addresses).collect::<Vec<_>>().join(" ");
    if address.is_empty() && has_quoted_text && name.contains('@') {
        // A quoted local part whose domain is no plain one: it keeps its quotes.
        let at = domain_at(&name);
        address = with_quoted_local_part(
            &at.map_or_else(|| name.clone(), |at| without_blanks_beside(&name, at)),
        );
        name.clear();
    }
    let (mut address, left_over) = without_wreckage(&address);
    for part in left_over {
        if !name.is_empty() {
            name.push(' ');
        }
        name.push_str(&part);
    }
    let mut is_named_by_comment = parts.text_is_comment;
    if name.is_empty() && !inner_comments.is_empty() {
        name = inner_comments.join(" ");
        is_named_by_comment = true;
    }
    // An entry of one text is an address when it has an "@", and a name when it has none.
    if name.is_empty() {
        name.clone_from(&address);
    }
    if address.is_empty() && !is_named_by_comment {
        address.clone_from(&name);
    }
    if address == name {
        if address.contains('@') {
            name.clear();
        } else {
            address.clear();
        }
    }
    AddressEntry {
        name,
        address,
        group: None,
    }
}

/// Puts back together a name with a comma that no quotes hold: `Joe Foo, PhD <joe@example.com>`
/// (`_mergeNameFragments`).
fn merge_name_fragments(entries: Vec<AddressEntry>) -> Vec<AddressEntry> {
    let mut merged = Vec::with_capacity(entries.len());
    let mut fragments: Vec<AddressEntry> = Vec::new();
    for mut entry in entries {
        let is_named = !entry.name.is_empty() && entry.group.is_none();
        if is_named && entry.address.is_empty() {
            fragments.push(entry);
            continue;
        }
        if is_named {
            let names = fragments.drain(..).map(|fragment| fragment.name);
            entry.name = names.chain([entry.name]).collect::<Vec<_>>().join(", ");
        }
        merged.append(&mut fragments);
        merged.push(entry);
    }
    merged.append(&mut fragments);
    merged
}

/// Where the `@` is that parts the domain of `address` from what is before it: the one in front
/// of a domain in brackets, which may hold others, or the last.
fn domain_at(address: &str) -> Option<usize> {
    let literal = address.rfind("@[").filter(|at| {
        address[at + 2..]
            .strip_suffix(']')
            .is_some_and(|inside| !inside.contains(['[', ']', '\\']))
    });
    literal.or_else(|| address.rfind('@'))
}

/// `address` with quotes around what is before its domain, when that needs them.
fn with_quoted_local_part(address: &str) -> String {
    let Some(at) = domain_at(address) else {
        return address.to_string();
    };
    let (user, domain) = address.split_at(at);
    let is_plain = !user.is_empty()
        && !user
            .chars()
            .any(|c| is_js_space(c) || "\"(),:;<>@[\\]".contains(c));
    if is_plain || quoted_string_end(user) == Some(user.len()) {
        return address.to_string();
    }
    let user = user.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{user}\"{domain}")
}

/// Where the quoted string `text` begins with ends.
fn quoted_string_end(text: &str) -> Option<usize> {
    let mut chars = text.char_indices().skip(1);
    if !text.starts_with('"') {
        return None;
    }
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some(at + 1),
            '\\' => {
                chars.next()?;
            }
            _ => {}
        }
    }
    None
}

/// Whether `text` is `user@domain` with no blank and one `@`, the domain in brackets aside.
fn is_address(text: &str) -> bool {
    text.split_once('@').is_some_and(|(user, domain)| {
        !user.is_empty() && !user.contains(is_js_space) && is_plain_domain(domain, |_| false)
    })
}

/// Whether `text` is the `@` and the domain that follow a quoted local part.
fn is_domain_after_quotes(text: &str) -> bool {
    text.strip_prefix('@')
        .is_some_and(|domain| is_plain_domain(domain, |c| c == '"'))
}

/// Whether `domain` holds no blank, no `@` and nothing `refused`, or is one in brackets.
fn is_plain_domain(domain: &str, refused: fn(char) -> bool) -> bool {
    let is_name =
        !domain.is_empty() && !domain.contains(|c| is_js_space(c) || c == '@' || refused(c));
    let is_literal = domain
        .strip_prefix('[')
        .and_then(|domain| domain.strip_suffix(']'))
        .is_some_and(|inside| {
            !inside.contains(|c| is_js_space(c) || matches!(c, '[' | ']' | '\\'))
        });
    is_name || is_literal
}

/// `text` without the blanks on either side of the `@` at `at`.
fn without_blanks_beside(text: &str, at: usize) -> String {
    let (before, after) = text.split_at(at);
    let after = after.strip_prefix('@').unwrap_or(after);
    format!(
        "{}@{}",
        before.trim_end_matches(is_js_space),
        after.trim_start_matches(is_js_space)
    )
}

/// `text` without the blanks beside the `@` before its domain, when it is plain which one that
/// is: the one after a quoted local part, or the only one (`_collapseAtSpacing`).
fn without_blanks_beside_at(text: &str) -> String {
    if let Some(end) = quoted_string_end(text) {
        let after = text[end..].trim_start_matches(is_js_space);
        if after
            .strip_prefix('@')
            .is_some_and(|domain| !domain.contains('@'))
        {
            return without_blanks_beside(text, text.len() - after.len());
        }
    }
    match (text.find('@'), text.rfind('@'), text.rfind('"')) {
        (Some(first), Some(last), quote) if first == last && quote < Some(first) => {
            without_blanks_beside(text, first)
        }
        _ => text.to_string(),
    }
}

/// The first address in `text` by a looser reading, which takes a further `@` in its domain:
/// what is before it, the address, and what is after (`LOOSE_TEXT_ADDR`).
fn loose_address(text: &str) -> Option<(String, String, String)> {
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    let chars: Vec<char> = text.chars().collect();
    let char_at = |at: Option<usize>| at.and_then(|at| chars.get(at)).copied();
    let is_boundary = |at: usize| is_word(char_at(at.checked_sub(1))) != is_word(char_at(Some(at)));
    let part = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
    let mut end = 0;
    while end < chars.len() {
        let start = end;
        let is_blank = is_js_space(chars[start]);
        while end < chars.len() && is_js_space(chars[end]) == is_blank {
            end += 1;
        }
        let Some(last) = (start + 1..=end).rev().find(|at| is_boundary(*at)) else {
            continue;
        };
        let mut word = start;
        for at in (start..end).filter(|at| !is_blank && chars[*at] == '@') {
            let first = (word..at).find(|from| is_boundary(*from));
            if let (Some(first), true) = (first, last > at + 1) {
                return Some((part(0, first), part(first, last), part(last, chars.len())));
            }
            word = at + 1;
        }
    }
    None
}

/// What an angle address holds without its comments and without the servers an old route names
/// before it (`<@relay.example,@other.example:ann@example.com>`), and the comments
/// (`_stripAddressComments`).
fn without_comments(address: &str) -> (String, Vec<String>) {
    let mut comments = Vec::new();
    let mut result = String::new();
    let mut comment = String::new();
    let mut depth = 0usize;
    let mut closer = None;
    // A comment stands for a blank, but not beside an "@", nor beside another blank.
    let mut is_blank_due = false;
    let mut has_quotes = false;
    let mut first = None;
    let mut route_end = None;
    let mut chars = address.chars().peekable();
    while let Some(c) = chars.next() {
        if depth > 0 {
            match c {
                '\\' if chars.peek().is_some() => comment.extend(chars.next()),
                ')' if depth == 1 => {
                    depth = 0;
                    comments.push(std::mem::take(&mut comment));
                    is_blank_due = !result.ends_with('@');
                }
                _ => {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    comment.push(c);
                }
            }
            continue;
        }
        if is_blank_due && c != '(' {
            is_blank_due = false;
            if !matches!(c, '@' | '<') && !is_js_space(c) {
                result.push(' ');
            }
        }
        if let Some(closing) = closer {
            if c == '\\' && closing == '"' && chars.peek().is_some() {
                result.push(c);
                result.extend(chars.next());
                continue;
            }
            if c == closing {
                closer = None;
            }
        } else {
            match c {
                '"' => {
                    closer = Some('"');
                    has_quotes = true;
                }
                ':' if route_end.is_none() && !has_quotes && first == Some('@') => {
                    route_end = Some(result.len() + 1);
                }
                '[' => closer = Some(']'),
                '(' => {
                    depth = 1;
                    continue;
                }
                '<' => {
                    // What is before a second bracket is no part of the address.
                    result.clear();
                    comments.clear();
                    has_quotes = false;
                    first = None;
                    route_end = None;
                    continue;
                }
                _ => {}
            }
        }
        result.push(c);
        first = first.or(Some(c).filter(|c| !is_js_space(*c)));
    }
    if depth > 0 {
        comments.push(comment);
    }
    if let Some(after) = route_end.and_then(|end| result.get(end..)) {
        if after.contains('@') {
            result = after.to_string();
        }
    }
    let trimmed = |text: String| text.trim_matches(is_js_space).to_string();
    let comments = comments
        .into_iter()
        .map(trimmed)
        .filter(|comment| !comment.is_empty())
        .collect();
    (trimmed(result), comments)
}

/// The address among the words of an angle address that holds more than one, and the others,
/// which become part of the name (`_recoverAddrSpec`).
fn without_wreckage(address: &str) -> (String, Vec<String>) {
    let address = without_blanks_beside_at(address);
    if !address.contains(is_js_space) {
        return (address, Vec::new());
    }
    if let Some(end) = quoted_string_end(&address) {
        let after = &address[end..];
        let domain_end = after.find(is_js_space).unwrap_or(after.len());
        if after.starts_with('@') && domain_end > 1 {
            // A quoted local part may hold blanks: what follows the domain is no part of it.
            let (mailbox, rest) = address.split_at(end + domain_end);
            let rest = rest.trim_start_matches(is_js_space);
            let rest = (!rest.is_empty()).then(|| rest.to_string());
            return (mailbox.to_string(), rest.into_iter().collect());
        }
    }
    if address.contains('"') {
        return (address, Vec::new());
    }
    let mut words: Vec<String> = address
        .split(is_js_space)
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect();
    let is_loose_address = |word: &String| {
        word.split_once('@')
            .is_some_and(|(user, domain)| !user.is_empty() && !domain.is_empty())
    };
    let at = words
        .iter()
        .position(|word| is_address(word))
        .or_else(|| words.iter().position(is_loose_address));
    match at {
        Some(at) => (words.remove(at), words),
        None => (address, Vec::new()),
    }
}
