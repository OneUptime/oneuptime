//! HAProxy's own HTTP log line (`HaproxyLogFormat.ts`, #11387): an `option httplog` or
//! `option httpslog` line, behind any syslog header, read field by field - the client from
//! `%ci`, the status from `%ST` (written before the request), the request from `%r`, and the
//! frontend, backend and server that say which site was asked.

use super::client_address_trust::read_address_text;
use super::scrubbed::read_scrubbed_address;

/// The frontend that took the request.
pub const HAPROXY_FRONTEND_ATTRIBUTE: &str = "haproxy.frontend_name";
/// The backend it was sent to.
pub const HAPROXY_BACKEND_ATTRIBUTE: &str = "haproxy.backend_name";
/// The server that answered.
pub const HAPROXY_SERVER_ATTRIBUTE: &str = "haproxy.server_name";

/// `HAPROXY_REFUSED_STATUS_WORDS`: " 400 " to " 499 ".
pub fn haproxy_refused_status_words() -> Vec<String> {
    (400..500).map(|status| format!(" {status} ")).collect()
}

/// `HAPROXY_NO_CONTENT_STATUS_WORDS`.
pub const HAPROXY_NO_CONTENT_STATUS_WORDS: [&str; 1] = [" 204 "];

const MAX_HEADER_LENGTH: usize = 512;
const MAX_CLIENT_LENGTH: usize = 128;
const MAX_NAME_LENGTH: usize = 255;
const MAX_METHOD_LENGTH: usize = 32;
const REQUEST_DATE_SHAPE: &[u8] = b"[00/Aaa/0000:00:00:00.000]";
const WORDS_AFTER_DATE: usize = 10;

/// Which of the sites behind HAProxy a request was for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HaproxyRoute {
    /// The frontend.
    pub frontend: String,
    /// The backend.
    pub backend: String,
    /// The server.
    pub server: String,
}

/// One HAProxy HTTP log line, as read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HaproxyLogLine {
    /// Its route.
    pub route: HaproxyRoute,
    /// The client field: an address, what a scrub rule left, or "unix".
    pub client: String,
    /// The status, 0 for none.
    pub status: i32,
    /// The method.
    pub method: String,
    /// The request target.
    pub target: String,
}

fn is_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_NAME_LENGTH
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
}

fn is_server_name(value: &str) -> bool {
    if value.len() >= 2 && value.starts_with('<') && value.ends_with('>') {
        return is_name(&value[1..value.len() - 1]);
    }

    is_name(value)
}

fn is_count(value: &str) -> bool {
    let digits = value
        .strip_prefix('+')
        .or_else(|| value.strip_prefix('-'))
        .unwrap_or(value);

    !digits.is_empty() && digits.len() <= 20 && digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_counts(value: &str, count: usize) -> bool {
    let parts: Vec<&str> = value.split('/').collect();

    parts.len() == count && parts.iter().all(|part| is_count(part))
}

fn is_termination_state(value: &str) -> bool {
    value.len() == 4
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphabetic() || byte == b'-')
}

fn is_request_date(bytes: &[u8], at: usize) -> bool {
    let Some(window) = bytes.get(at..at + REQUEST_DATE_SHAPE.len()) else {
        return false;
    };

    REQUEST_DATE_SHAPE
        .iter()
        .zip(window)
        .all(|(expected, byte)| match expected {
            b'0' => byte.is_ascii_digit(),
            b'A' | b'a' => byte.is_ascii_alphabetic(),
            other => other == byte,
        })
}

fn find_request_date(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut from = 0;

    while let Some(offset) = text.get(from..).and_then(|rest| rest.find('[')) {
        let open = from + offset;

        if open > MAX_HEADER_LENGTH + MAX_CLIENT_LENGTH {
            return None;
        }

        if open > 0 && bytes[open - 1] == b' ' && is_request_date(bytes, open) {
            return Some(open);
        }

        from = open + 1;
    }

    None
}

fn read_client(text: &str, date: usize) -> Option<String> {
    let end = date - 1;
    let start = if end > 0 {
        text[..end].rfind(' ').map_or(0, |space| space + 1)
    } else {
        0
    };
    let mut field = text.get(start..end)?;

    if field.starts_with('<') {
        let close = field.find('>');
        let priority = close.map_or("", |close| &field[1..close]);

        if priority.is_empty()
            || priority.len() > 3
            || !priority.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }

        field = &field[close.unwrap_or(0) + 1..];
    }

    if field.is_empty() || super::js::js_len(field) > MAX_CLIENT_LENGTH {
        return None;
    }

    let colon = field.rfind(':')?;
    let port = &field[colon + 1..];

    if colon == 0 || port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }

    let client = &field[..colon];

    if client == "unix"
        || !read_address_text(client).is_empty()
        || read_scrubbed_address(client).is_some()
    {
        Some(client.to_owned())
    } else {
        None
    }
}

fn read_status(value: &str) -> Option<i32> {
    if value == "-1" {
        return Some(0);
    }

    if value.len() != 3 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    let status: i32 = value.parse().ok()?;

    Some(if (100..=599).contains(&status) {
        status
    } else {
        0
    })
}

fn read_request(request: &str) -> (String, String) {
    let first_space = request.find(' ');
    let method = first_space.map_or(request, |space| &request[..space]);

    if method.is_empty()
        || method.len() > MAX_METHOD_LENGTH
        || !method.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return (String::new(), String::new());
    }

    let Some(first_space) = first_space else {
        return (method.to_owned(), String::new());
    };

    let last_space = request.rfind(' ').unwrap_or(first_space);
    let target = if last_space > first_space {
        &request[first_space + 1..last_space]
    } else {
        &request[first_space + 1..]
    };

    (method.to_owned(), target.to_owned())
}

/// `readHaproxyLogClient`: the client field of a line that starts as HAProxy writes one.
pub fn read_haproxy_log_client(text: &str) -> Option<String> {
    let date = find_request_date(text)?;

    read_client(text, date)
}

/// `readHaproxyLogLine`: an HAProxy HTTP log line, read whole, or `None`.
pub fn read_haproxy_log_line(text: &str) -> Option<HaproxyLogLine> {
    let bytes = text.as_bytes();
    let date = find_request_date(text)?;
    let client = read_client(text, date)?;
    let mut position = date + REQUEST_DATE_SHAPE.len();

    if bytes.get(position) != Some(&b' ') {
        return None;
    }

    position += 1;
    let mut words: Vec<&str> = Vec::with_capacity(WORDS_AFTER_DATE);

    while words.len() < WORDS_AFTER_DATE {
        let end = position + text.get(position..)?.find(' ')?;

        if end == position {
            return None;
        }

        words.push(&text[position..end]);
        position = end + 1;
    }

    let frontend = words[0].strip_suffix('~').unwrap_or(words[0]);
    let route = words[1];
    let (backend, server) = match route.find('/') {
        Some(slash) => (&route[..slash], &route[slash + 1..]),
        None => ("", ""),
    };
    let status = read_status(words[3]);

    if !is_name(frontend)
        || !is_name(backend)
        || !is_server_name(server)
        || !is_counts(words[2], 5)
        || status.is_none()
        || !is_count(words[4])
        || !is_termination_state(words[7])
        || !is_counts(words[8], 5)
        || !is_counts(words[9], 2)
    {
        return None;
    }

    for _ in 0..2 {
        if bytes.get(position) != Some(&b'{') {
            break;
        }

        let close = position + 1 + text.get(position + 1..)?.find('}')?;

        if bytes.get(close + 1) != Some(&b' ') {
            return None;
        }

        let captured = &text[position + 1..close];

        if captured.contains('{') || captured.contains('"') {
            return None;
        }

        position = close + 2;
    }

    if bytes.get(position) != Some(&b'"') {
        return None;
    }

    let close = text
        .get(position + 1..)?
        .find('"')
        .map(|offset| position + 1 + offset);
    let request = match close {
        Some(close) => &text[position + 1..close],
        None => &text[position + 1..],
    };

    if let Some(close) = close {
        let rest = &text[close + 1..];

        if !rest.is_empty() && (!rest.starts_with(' ') || rest.contains('"')) {
            return None;
        }
    }

    let (method, target) = read_request(request);

    Some(HaproxyLogLine {
        route: HaproxyRoute {
            frontend: frontend.to_owned(),
            backend: backend.to_owned(),
            server: server.to_owned(),
        },
        client,
        status: status.unwrap_or(0),
        method,
        target,
    })
}
