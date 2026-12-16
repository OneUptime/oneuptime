//! A project's own nginx `log_format` (`AccessLogFormat.ts`, #11048): read once, then a line in
//! it is read field by field - the address that connected from `$remote_addr` (or
//! `$realip_remote_addr`), X-Forwarded-For from `$http_x_forwarded_for` wherever it is, the
//! request, status, size, type and user agent from their own fields. A field is told apart
//! only where what follows it cannot be inside it; a format whose connection address cannot
//! be told apart so is refused.

use super::client_address_trust::read_address_text;
use super::js::{js_len, js_trim, js_trim_end, js_trim_start};
use super::scrubbed::read_scrubbed_address;

/// The longest format read.
pub const MAX_ACCESS_LOG_FORMAT_LENGTH: usize = 4096;

/// The nginx variables a line is read by (`ACCESS_LOG_VARIABLES`).
pub mod variables {
    /// The address that connected.
    pub const CONNECTION: &str = "remote_addr";
    /// The address that connected, when the realip module rewrote `$remote_addr`.
    pub const REAL_CONNECTION: &str = "realip_remote_addr";
    /// The X-Forwarded-For header.
    pub const FORWARDED_FOR: &str = "http_x_forwarded_for";
    /// The request line.
    pub const REQUEST: &str = "request";
    /// The method.
    pub const METHOD: &str = "request_method";
    /// The target.
    pub const TARGET: &str = "request_uri";
    /// The status.
    pub const STATUS: &str = "status";
    /// The body's size.
    pub const BODY_SIZE: &str = "body_bytes_sent";
    /// The user agent.
    pub const USER_AGENT: &str = "http_user_agent";
    /// The answer's Content-Type.
    pub const CONTENT_TYPE: &str = "sent_http_content_type";
}

/// How a format escapes what it writes (`escape=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessLogEscape {
    /// nginx's default.
    Default,
    /// `escape=json`.
    Json,
    /// `escape=none`.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueClass {
    Address,
    Digits,
    Number,
    TimeLocal,
    Word,
    Text,
}

fn class_of(name: &str) -> ValueClass {
    match name {
        "remote_addr"
        | "realip_remote_addr"
        | "server_addr"
        | "proxy_protocol_addr"
        | "proxy_protocol_server_addr" => ValueClass::Address,
        "status"
        | "body_bytes_sent"
        | "bytes_sent"
        | "request_length"
        | "connection"
        | "connection_requests"
        | "pid"
        | "remote_port"
        | "server_port"
        | "realip_remote_port"
        | "proxy_protocol_port" => ValueClass::Digits,
        "request_time" | "msec" | "gzip_ratio" => ValueClass::Number,
        "time_local" => ValueClass::TimeLocal,
        "time_iso8601" | "request_method" | "server_protocol" | "scheme" | "request_id"
        | "pipe" | "https" => ValueClass::Word,
        _ => ValueClass::Text,
    }
}

fn may_hold(value_class: ValueClass, character: char) -> bool {
    if character == '"' {
        return false;
    }

    match value_class {
        ValueClass::Address => character.is_ascii_alphanumeric() || ".:-%_[]*".contains(character),
        ValueClass::Digits => character.is_ascii_digit() || character == '-',
        ValueClass::Number => character.is_ascii_digit() || character == '.' || character == '-',
        ValueClass::TimeLocal => character.is_ascii_alphanumeric() || "/:+- ".contains(character),
        ValueClass::Word => character != ' ' && character != '\t',
        ValueClass::Text => true,
    }
}

fn is_time_local(value: &str) -> bool {
    let shape = "00/Aaa/0000:00:00:00 +0000";
    let characters: Vec<char> = value.chars().collect();

    if js_len(value) != 26 || characters.len() != 26 {
        return false;
    }

    shape
        .chars()
        .zip(characters)
        .all(|(expected, character)| match expected {
            '0' => character.is_ascii_digit(),
            'A' | 'a' => character.is_ascii_alphabetic(),
            '+' => character == '+' || character == '-',
            other => character == other,
        })
}

fn is_value_of(value_class: ValueClass, value: &str) -> bool {
    if value == "-" {
        return true;
    }

    match value_class {
        ValueClass::Address => {
            !read_address_text(value).is_empty()
                || value == "unix:"
                || read_scrubbed_address(value).is_some()
        }
        ValueClass::Digits => !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()),
        ValueClass::Number => {
            !value.is_empty()
                && !value.starts_with('.')
                && !value.ends_with('.')
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'.')
                && value.find('.') == value.rfind('.')
        }
        ValueClass::TimeLocal => is_time_local(value),
        ValueClass::Word => {
            !value.is_empty() && value.chars().all(|c| may_hold(ValueClass::Word, c))
        }
        ValueClass::Text => true,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FormatVariable {
    name: String,
    value_class: ValueClass,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FormatRun {
    literals: Vec<String>,
    variables: Vec<FormatVariable>,
}

/// A project's access log format, read (`AccessLogFormat`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessLogFormat {
    /// The format's pattern, its quoted parts joined.
    pub pattern: String,
    /// How it escapes.
    pub escape: AccessLogEscape,
    runs: Vec<FormatRun>,
    /// The variable the address that connected is read from.
    pub connection_variable: String,
    /// Whether the format logs X-Forwarded-For.
    pub reads_forwarded_for: bool,
}

/// What is wrong with a format (`AccessLogFormatProblem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessLogFormatProblem {
    /// Longer than `MAX_ACCESS_LOG_FORMAT_LENGTH`.
    TooLong {
        /// The longest read.
        max: usize,
    },
    /// A quote never closes.
    NotClosed,
    /// It names no field.
    NoField,
    /// It does not log the address that connected.
    NoConnectionAddress,
    /// Where a variable ends cannot be told.
    UnclearField {
        /// The variable.
        variable: String,
    },
    /// It is HAProxy's.
    HaproxyFormat,
}

const HAPROXY_FORMAT_WORDS: [&str; 8] = [
    "log-format ",
    "option httplog",
    "option httpslog",
    "%ci",
    "%[src",
    "%{+Q}r",
    "%ST",
    "%tsc",
];

fn is_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r')
}

struct DirectiveWord {
    value: String,
    is_quoted: bool,
}

fn read_directive_words(text: &str) -> Option<Vec<DirectiveWord>> {
    let characters: Vec<char> = text.chars().collect();
    let mut words = Vec::new();
    let mut index = 0;

    while index < characters.len() {
        let character = characters[index];

        if is_space(character) {
            index += 1;
            continue;
        }

        if character == '#' {
            index = characters[index..]
                .iter()
                .position(|c| *c == '\n')
                .map_or(characters.len(), |offset| index + offset + 1);
            continue;
        }

        if character == ';' {
            words.push(DirectiveWord {
                value: ";".to_owned(),
                is_quoted: false,
            });
            index += 1;
            continue;
        }

        if character == '\'' || character == '"' {
            let mut value = String::new();
            let mut closed = false;
            index += 1;

            while index < characters.len() {
                let inner = characters[index];

                if inner == '\\' && index + 1 < characters.len() {
                    let next = characters[index + 1];

                    match next {
                        '"' | '\'' | '\\' => value.push(next),
                        'n' => value.push('\n'),
                        't' => value.push('\t'),
                        'r' => value.push('\r'),
                        other => {
                            value.push('\\');
                            value.push(other);
                        }
                    }

                    index += 2;
                    continue;
                }

                if inner == character {
                    closed = true;
                    index += 1;
                    break;
                }

                value.push(inner);
                index += 1;
            }

            if !closed {
                return None;
            }

            words.push(DirectiveWord {
                value,
                is_quoted: true,
            });
            continue;
        }

        let mut value = String::new();

        while index < characters.len()
            && !is_space(characters[index])
            && !matches!(characters[index], ';' | '\'' | '"')
        {
            value.push(characters[index]);
            index += 1;
        }

        words.push(DirectiveWord {
            value,
            is_quoted: false,
        });
    }

    Some(words)
}

fn read_escape(word: &str) -> Option<AccessLogEscape> {
    let value = word.strip_prefix("escape=")?;

    Some(match value {
        "json" => AccessLogEscape::Json,
        "none" => AccessLogEscape::None,
        _ => AccessLogEscape::Default,
    })
}

fn read_pattern(text: &str) -> Option<(String, AccessLogEscape)> {
    let joined = text
        .split('\n')
        .filter(|line| !js_trim(line).starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let mut source = js_trim(&joined);
    let mut escape = AccessLogEscape::Default;

    if let Some(rest) = source.strip_prefix("log-format-upstream:") {
        source = js_trim(rest);
    }

    let is_directive = source.starts_with("log_format")
        && (source.len() == "log_format".len()
            || source["log_format".len()..]
                .chars()
                .next()
                .is_some_and(is_space));

    if is_directive || source.starts_with('\'') || source.starts_with('"') {
        let words = read_directive_words(source)?;
        let mut rest: Vec<&DirectiveWord> = if is_directive {
            words.iter().skip(2).collect()
        } else {
            words.iter().collect()
        };

        if let Some(end) = rest
            .iter()
            .position(|word| !word.is_quoted && word.value == ";")
        {
            rest.truncate(end);
        }

        let mut parts: Vec<&str> = Vec::new();

        for word in &rest {
            let word_escape = if word.is_quoted {
                None
            } else {
                read_escape(&word.value)
            };

            match word_escape {
                Some(word_escape) => escape = word_escape,
                None => parts.push(&word.value),
            }
        }

        if is_directive
            || rest
                .iter()
                .all(|word| word.is_quoted || read_escape(&word.value).is_some())
        {
            return Some((parts.concat(), escape));
        }
    }

    let flattened = source
        .replace('\r', "")
        .split('\n')
        .collect::<Vec<_>>()
        .join(" ");

    Some((js_trim(&flattened).to_owned(), escape))
}

fn is_name_character(character: Option<char>) -> bool {
    character.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn read_runs(pattern: &str) -> Vec<FormatRun> {
    let characters: Vec<char> = pattern.chars().collect();
    let mut runs: Vec<FormatRun> = vec![FormatRun {
        literals: vec![String::new()],
        variables: Vec::new(),
    }];
    let mut index = 0;

    while index < characters.len() {
        let character = characters[index];

        if character == '$' {
            let mut name = String::new();
            let mut after = index + 1;

            if characters.get(after) == Some(&'{') {
                if let Some(offset) = characters[after + 1..].iter().position(|c| *c == '}') {
                    let close = after + 1 + offset;
                    let braced: String = characters[after + 1..close].iter().collect();

                    if !braced.is_empty() && braced.chars().all(|c| is_name_character(Some(c))) {
                        name = braced;
                        after = close + 1;
                    }
                }
            } else {
                while is_name_character(characters.get(after).copied()) {
                    name.push(characters[after]);
                    after += 1;
                }
            }

            if !name.is_empty() {
                let lower = name.to_lowercase();

                if let Some(run) = runs.last_mut() {
                    run.variables.push(FormatVariable {
                        value_class: class_of(&lower),
                        name: lower,
                    });
                    run.literals.push(String::new());
                }

                index = after;
                continue;
            }
        }

        if character == '"' {
            runs.push(FormatRun {
                literals: vec![String::new()],
                variables: Vec::new(),
            });
        } else if let Some(literal) = runs.last_mut().and_then(|run| run.literals.last_mut()) {
            literal.push(character);
        }

        index += 1;
    }

    if let Some(first) = runs.first_mut().and_then(|run| run.literals.first_mut()) {
        *first = js_trim_start(first).to_owned();
    }

    if let Some(last) = runs.last_mut().and_then(|run| run.literals.last_mut()) {
        *last = js_trim_end(last).to_owned();
    }

    runs
}

fn resolvable_variables(run: &FormatRun) -> Vec<usize> {
    let mut resolved = Vec::new();
    let count = run.variables.len();
    let mut left = 0;

    while left + 1 < count {
        let separator = &run.literals[left + 1];

        match separator.chars().next() {
            Some(first) if !may_hold(run.variables[left].value_class, first) => {}
            _ => break,
        }

        resolved.push(left);
        left += 1;
    }

    let mut right = count.saturating_sub(1);

    while count > 0 && right > left {
        let separator = &run.literals[right];

        match separator.chars().last() {
            Some(last) if !may_hold(run.variables[right].value_class, last) => {}
            _ => break,
        }

        resolved.push(right);
        right -= 1;
    }

    if right == left && count > 0 {
        resolved.push(left);
    }

    resolved
}

fn is_resolvable(runs: &[FormatRun], name: &str) -> bool {
    runs.iter().any(|run| {
        let resolved = resolvable_variables(run);

        run.variables
            .iter()
            .enumerate()
            .any(|(index, variable)| variable.name == name && resolved.contains(&index))
    })
}

fn logs(runs: &[FormatRun], name: &str) -> bool {
    runs.iter()
        .any(|run| run.variables.iter().any(|variable| variable.name == name))
}

/// `readAccessLogFormat`: the format a project gave, or what is wrong with it; `Ok(None)` for
/// none given.
pub fn read_access_log_format(
    text: &str,
) -> Result<Option<AccessLogFormat>, AccessLogFormatProblem> {
    let given = js_trim(text);

    if given.is_empty() {
        return Ok(None);
    }

    if js_len(given) > MAX_ACCESS_LOG_FORMAT_LENGTH {
        return Err(AccessLogFormatProblem::TooLong {
            max: MAX_ACCESS_LOG_FORMAT_LENGTH,
        });
    }

    if !given.contains('$') && HAPROXY_FORMAT_WORDS.iter().any(|word| given.contains(word)) {
        return Err(AccessLogFormatProblem::HaproxyFormat);
    }

    let (pattern, escape) = read_pattern(given).ok_or(AccessLogFormatProblem::NotClosed)?;
    let runs = read_runs(&pattern);

    if !runs.iter().any(|run| !run.variables.is_empty()) {
        return Err(AccessLogFormatProblem::NoField);
    }

    let connection_variable = if logs(&runs, variables::REAL_CONNECTION) {
        variables::REAL_CONNECTION
    } else if logs(&runs, variables::CONNECTION) {
        variables::CONNECTION
    } else {
        return Err(AccessLogFormatProblem::NoConnectionAddress);
    };
    let reads_forwarded_for = logs(&runs, variables::FORWARDED_FOR);
    let mut names = vec![connection_variable];

    if reads_forwarded_for {
        names.push(variables::FORWARDED_FOR);
    }

    for name in names {
        if !is_resolvable(&runs, name) {
            return Err(AccessLogFormatProblem::UnclearField {
                variable: name.to_owned(),
            });
        }
    }

    Ok(Some(AccessLogFormat {
        pattern,
        escape,
        runs,
        connection_variable: connection_variable.to_owned(),
        reads_forwarded_for,
    }))
}

/// `getAccessLogFormatError`: what is wrong with a format, in an English sentence.
pub fn get_access_log_format_error(text: &str) -> Option<String> {
    let problem = read_access_log_format(text).err()?;

    Some(match problem {
        AccessLogFormatProblem::TooLong { max } => {
            format!("Your log format is too long. OneUptime reads one of up to {max} characters.")
        }
        AccessLogFormatProblem::NotClosed => {
            "A quote in your log format never closes. Paste it as your nginx.conf writes it.".to_owned()
        }
        AccessLogFormatProblem::NoField => {
            "This is no nginx log format: it names no field, such as $remote_addr.".to_owned()
        }
        AccessLogFormatProblem::NoConnectionAddress => "Your log format must log the address that connected, $remote_addr, so OneUptime can tell whether it was a proxy you trust.".to_owned(),
        AccessLogFormatProblem::UnclearField { variable } => format!(
            "OneUptime can't tell where ${variable} ends in your log format. Put it in quotes, as \"${variable}\"."
        ),
        AccessLogFormatProblem::HaproxyFormat => "This is an HAProxy log format. OneUptime reads HAProxy's httplog and httpslog lines as they are, so leave this empty.".to_owned(),
    })
}

// A JSON-escaped line with each escape masked, the same length in bytes.
fn mask_json_escapes(line: &str) -> String {
    let mut masked = String::with_capacity(line.len());
    let mut characters = line.chars();

    while let Some(character) = characters.next() {
        if character == '\\' {
            if let Some(next) = characters.next() {
                masked.extend(std::iter::repeat_n('\u{1}', 1 + next.len_utf8()));
                continue;
            }
        }

        masked.push(character);
    }

    masked
}

fn read_run(
    line: &str,
    masked: &str,
    start: usize,
    end: usize,
    run: &FormatRun,
) -> Option<Vec<(usize, String)>> {
    let literals = &run.literals;
    let count = run.variables.len();
    let leading = literals.first()?.as_str();
    let trailing = literals.get(count)?.as_str();
    let text = masked.get(start..end)?;

    if !text.starts_with(leading) || !text.ends_with(trailing) {
        return None;
    }

    if count == 0 {
        return (text == leading).then(Vec::new);
    }

    let first = leading.len();
    let last = text.len().checked_sub(trailing.len())?;

    if first > last {
        return None;
    }

    let mut spans: Vec<(usize, usize, usize)> = Vec::new();
    let mut position = first;
    let mut left = 0;

    while left + 1 < count {
        let separator = literals[left + 1].as_str();

        match separator.chars().next() {
            Some(c) if !may_hold(run.variables[left].value_class, c) => {}
            _ => break,
        }

        let at = position + text.get(position..)?.find(separator)?;

        if at > last {
            return None;
        }

        spans.push((left, position, at));
        position = at + separator.len();
        left += 1;
    }

    let mut span_end = last;
    let mut right = count - 1;

    while right > left {
        let separator = literals[right].as_str();

        match separator.chars().last() {
            Some(c) if !may_hold(run.variables[right].value_class, c) => {}
            _ => break,
        }

        let from = span_end.saturating_sub(separator.len());
        let limit = (from + separator.len()).min(text.len());
        let at = text.get(..limit)?.rfind(separator)?;

        if at < position {
            return None;
        }

        spans.push((right, at + separator.len(), span_end));
        span_end = at;
        right -= 1;
    }

    if right == left {
        if position > span_end {
            return None;
        }

        spans.push((left, position, span_end));
    }

    let mut values = Vec::new();

    for (index, from, to) in spans {
        let value = line.get(start + from..start + to)?;

        if !is_value_of(run.variables[index].value_class, value) {
            return None;
        }

        values.push((index, value.to_owned()));
    }

    Some(values)
}

/// `readAccessLogFields`: a line's fields by the format's variables, `None` for a line not in
/// the format.
pub fn read_access_log_fields(
    line: &str,
    format: &AccessLogFormat,
) -> Option<Vec<(String, String)>> {
    let text = js_trim(line);
    let masked = if format.escape == AccessLogEscape::Json {
        mask_json_escapes(text)
    } else {
        text.to_owned()
    };
    let mut quotes: Vec<usize> = Vec::new();

    for (at, byte) in masked.bytes().enumerate() {
        if byte == b'"' {
            quotes.push(at);

            if quotes.len() >= format.runs.len() {
                return None;
            }
        }
    }

    if quotes.len() + 1 != format.runs.len() {
        return None;
    }

    let mut fields: Vec<(String, String)> = Vec::new();
    let mut start = 0;

    for (index, run) in format.runs.iter().enumerate() {
        let end = quotes.get(index).copied().unwrap_or(text.len());

        for (variable, value) in read_run(text, &masked, start, end, run)? {
            let name = &run.variables[variable].name;

            match fields.iter().find(|(existing, _)| existing == name) {
                Some((_, before)) if *before != value => return None,
                Some(_) => {}
                None => fields.push((name.clone(), value)),
            }
        }

        start = end + 1;
    }

    Some(fields)
}

/// A format people use, as its configuration writes it (`KNOWN_ACCESS_LOG_FORMATS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownAccessLogFormat {
    /// Its key.
    pub key: &'static str,
    /// Its name.
    pub name: &'static str,
    /// Its text.
    pub text: &'static str,
}

/// nginx's main format and ingress-nginx's upstreaminfo.
pub const KNOWN_ACCESS_LOG_FORMATS: [KnownAccessLogFormat; 2] = [
    KnownAccessLogFormat {
        key: "nginx-main",
        name: "nginx main",
        text: "log_format main '$remote_addr - $remote_user [$time_local] \"$request\" '\n                '$status $body_bytes_sent \"$http_referer\" '\n                '\"$http_user_agent\" \"$http_x_forwarded_for\"';",
    },
    KnownAccessLogFormat {
        key: "ingress-nginx-upstreaminfo",
        name: "ingress-nginx upstreaminfo",
        text: "log_format upstreaminfo '$remote_addr - $remote_user [$time_local] \"$request\" '\n    '$status $body_bytes_sent \"$http_referer\" \"$http_user_agent\" '\n    '$request_length $request_time [$proxy_upstream_name] [$proxy_alternative_upstream_name] $upstream_addr '\n    '$upstream_response_length $upstream_response_time $upstream_status $req_id';",
    },
];
