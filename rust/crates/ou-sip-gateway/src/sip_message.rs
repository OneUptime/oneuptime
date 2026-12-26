//! RFC 3261 SIP messages: the parser, the writers and the framer that cuts a
//! TCP or TLS byte stream into messages (`SipMessage.ts`).

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};

use ou_config::js::is_whitespace;

use crate::js;
use crate::GatewayError;

/// A SIP request or response, its header names lowercased (compact forms
/// read as the long ones) with every value each was given, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SipMessage {
    pub is_response: bool,
    pub method: Option<String>,
    pub request_uri: Option<String>,
    pub status_code: Option<u16>,
    pub reason_phrase: Option<String>,
    pub headers: BTreeMap<String, Vec<String>>,
    pub body: String,
}

impl SipMessage {
    /// The first value of header `name` (`getSipHeader`).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_lowercase())
            .and_then(|values| values.first())
            .map(String::as_str)
    }

    /// Every value of header `name`.
    pub fn header_values(&self, name: &str) -> &[String] {
        self.headers
            .get(&name.to_lowercase())
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// The status code, 0 when it is a request (`msg.statusCode || 0`).
    pub fn code(&self) -> u16 {
        self.status_code.unwrap_or_default()
    }

    /// Notes in a request where it came from, for the way its answer takes (RFC 3261, 18.2.1;
    /// RFC 3581, 4).
    pub(crate) fn came_from(&mut self, source: SocketAddr) {
        let line = match self
            .headers
            .get_mut("via")
            .and_then(|vias| vias.first_mut())
        {
            Some(line) if !self.is_response => line,
            _ => return,
        };
        let (via, others) = line.split_at(line.find(',').unwrap_or(line.len()));
        let mut parts: Vec<String> = via.split(';').map(str::to_string).collect();
        let sent_by = parts
            .first()
            .and_then(|part| part.split_whitespace().last());
        let host = sent_by.map(|host| match host.strip_prefix('[') {
            Some(host) => host.split(']').next().unwrap_or_default(),
            None => host.split(':').next().unwrap_or_default(),
        });
        let ip = source.ip().to_canonical();
        let is_there = host
            .and_then(|host| host.parse::<IpAddr>().ok())
            .is_some_and(|host| host.to_canonical() == ip);
        let port = parts
            .iter_mut()
            .find(|part| part.trim().eq_ignore_ascii_case("rport"));
        if port.is_none() && is_there {
            return;
        }
        if let Some(port) = port {
            *port = format!("rport={}", source.port());
        }
        parts.retain(|part| !starts_with_ignore_case(part.trim(), "received="));
        parts.push(format!("received={ip}"));
        *line = format!("{}{others}", parts.join(";"));
    }
}

/// The first value of header `name` of `msg` (`getSipHeader`).
pub fn get_sip_header<'a>(msg: &'a SipMessage, name: &str) -> Option<&'a str> {
    msg.header(name)
}

/// The compact header forms the parser reads as their long names.
fn canonical_header_name(name: &str) -> &str {
    match name {
        "v" => "via",
        "f" => "from",
        "t" => "to",
        "i" => "call-id",
        "m" => "contact",
        "l" => "content-length",
        "c" => "content-type",
        other => other,
    }
}

fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `text` without the run of JavaScript white space it starts with.
fn skip_whitespace(text: &str) -> &str {
    text.trim_start_matches(is_whitespace)
}

/// Whether `text` starts with `prefix`, ASCII letters in any case, as a
/// JavaScript regular expression with `i` compares them.
fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.is_char_boundary(prefix.len())
        && text[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// The tag parameter of a From or To value (`extractTagFromHeader`): the
/// first `;tag=` (any case, spaces allowed after the `;`) followed by a
/// value, up to the next `;`, `>` or white space.
pub fn extract_tag_from_header(header_value: Option<&str>) -> String {
    let Some(value) = header_value else {
        return String::new();
    };
    for (index, _) in value.match_indices(';') {
        let after = skip_whitespace(&value[index + 1..]);
        if !starts_with_ignore_case(after, "tag=") {
            continue;
        }
        let tag = &after[4..];
        let end = tag
            .find(|ch: char| ch == ';' || ch == '>' || is_whitespace(ch))
            .unwrap_or(tag.len());
        if end > 0 {
            return js::trim_string(&tag[..end]);
        }
    }
    String::new()
}

/// A CSeq value's sequence number and method (`parseCSeqHeader`): digits,
/// white space, then the method's letters, uppercased.
pub fn parse_cseq_header(header_value: Option<&str>) -> Option<(u64, String)> {
    let text = ou_config::js::trim(header_value?);
    let digits_end = text
        .bytes()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(text.len());
    if digits_end == 0 {
        return None;
    }
    let rest = &text[digits_end..];
    let after_space = skip_whitespace(rest);
    if after_space.len() == rest.len() {
        return None;
    }
    let letters_end = after_space
        .bytes()
        .position(|byte| !byte.is_ascii_alphabetic())
        .unwrap_or(after_space.len());
    if letters_end == 0 {
        return None;
    }
    // A number longer than u64 holds is no sequence number this gateway sent.
    let seq = text[..digits_end].parse::<u64>().unwrap_or(u64::MAX);
    Some((seq, after_space[..letters_end].to_ascii_uppercase()))
}

/// `SIP/2.0 <3 digits> <reason>`, as `/^SIP\/2\.0\s+(\d{3})\s*(.*)$/i` reads it.
fn parse_status_line(line: &str) -> Option<(u16, String)> {
    if !starts_with_ignore_case(line, "SIP/2.0") {
        return None;
    }
    let rest = &line[7..];
    let after_space = skip_whitespace(rest);
    if after_space.len() == rest.len() {
        return None;
    }
    let digits = after_space.get(..3)?;
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let reason = skip_whitespace(&after_space[3..]);
    if reason.chars().any(is_line_terminator) {
        return None;
    }
    let code = digits.parse::<u16>().ok()?;
    Some((code, js::trim_string(reason)))
}

/// `METHOD request-uri SIP/2.0`, as `/^([A-Z]+)\s+(\S+)\s+SIP\/2\.0$/i` reads it.
fn parse_request_line(line: &str) -> Option<(String, String)> {
    let method_end = line
        .bytes()
        .position(|byte| !byte.is_ascii_alphabetic())
        .unwrap_or(line.len());
    if method_end == 0 {
        return None;
    }
    let rest = &line[method_end..];
    let after_method = skip_whitespace(rest);
    if after_method.len() == rest.len() {
        return None;
    }
    let uri_end = after_method.find(is_whitespace)?;
    let uri = &after_method[..uri_end];
    let rest = &after_method[uri_end..];
    let version = skip_whitespace(rest);
    if !version.eq_ignore_ascii_case("SIP/2.0") {
        return None;
    }
    Some((line[..method_end].to_ascii_uppercase(), uri.to_string()))
}

/// Parses one SIP message (`parseSipMessage`). Its bytes are read as UTF-8,
/// with U+FFFD for any that are not; headers end at the first blank line
/// (`\r\n\r\n`, else `\n\n`), and a Content-Length cuts the body to its size
/// in bytes.
pub fn parse_sip_message(raw: &[u8]) -> Result<SipMessage, GatewayError> {
    let text = String::from_utf8_lossy(raw);
    let (header_part, body_part) = match text.find("\r\n\r\n") {
        Some(index) => (&text[..index], &text[index + 4..]),
        None => match text.find("\n\n") {
            Some(index) => (&text[..index], &text[index + 2..]),
            None => (&text[..], ""),
        },
    };

    let mut lines = header_part
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line));
    let start_line = js::trim_string(lines.next().unwrap_or_default());
    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for line in lines {
        let Some(colon) = line.find(':') else {
            continue;
        };
        if colon == 0 {
            continue;
        }
        let raw_name = js::trim_string(&line[..colon]).to_lowercase();
        let name = canonical_header_name(&raw_name).to_string();
        let value = js::trim_string(&line[colon + 1..]);
        headers.entry(name).or_default().push(value);
    }

    let mut body = body_part.to_string();
    if let Some(declared) = headers
        .get("content-length")
        .and_then(|values| values.first())
    {
        let expected = js::number_from_str(declared);
        if js::is_integer(expected) && expected >= 0.0 {
            let bytes = body_part.as_bytes();
            // A non-negative integer; one past the body's size keeps it whole.
            let keep = if expected >= bytes.len() as f64 {
                bytes.len()
            } else {
                expected as usize
            };
            body = String::from_utf8_lossy(&bytes[..keep]).into_owned();
        }
    }

    if let Some((code, reason)) = parse_status_line(&start_line) {
        return Ok(SipMessage {
            is_response: true,
            method: None,
            request_uri: None,
            status_code: Some(code),
            reason_phrase: Some(reason),
            headers,
            body,
        });
    }

    if let Some((method, uri)) = parse_request_line(&start_line) {
        return Ok(SipMessage {
            is_response: false,
            method: Some(method),
            request_uri: Some(uri),
            status_code: None,
            reason_phrase: None,
            headers,
            body,
        });
    }

    Err(GatewayError::Message(format!(
        "Invalid SIP start line: \"{}\"",
        ou_config::js::substring(&start_line, 80)
    )))
}

/// Maximum bytes buffered on a single SIP TCP/TLS connection before dropping the peer
/// (protects against unbounded heap allocation from unterminated headers or huge Content-Length).
pub(crate) const MAX_SIP_STREAM_BUFFER_BYTES: usize = 256 * 1024;

/// Returns whether `value` contains SIP framing control characters (`\r`, `\n`, or `\0`).
pub(crate) fn contains_sip_ctl(value: &str) -> bool {
    value.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0'))
}

/// Strips SIP framing control characters (`\r`, `\n`, `\0`) from a header line component.
fn strip_sip_ctl(value: &str) -> String {
    if !contains_sip_ctl(value) {
        return value.to_owned();
    }
    value
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\0'))
        .collect()
}

fn serialize(start_line: String, headers: &[(&str, &str)], body: Option<&str>) -> Vec<u8> {
    let body = body.unwrap_or_default().as_bytes();
    let mut lines = vec![strip_sip_ctl(&start_line)];
    let mut has_content_length = false;
    for (name, value) in headers {
        let clean_name = strip_sip_ctl(name);
        let clean_value = strip_sip_ctl(value);
        if clean_name.eq_ignore_ascii_case("content-length") {
            has_content_length = true;
        }
        lines.push(format!("{clean_name}: {clean_value}"));
    }
    if !has_content_length {
        lines.push(format!("Content-Length: {}", body.len()));
    }
    let mut out = format!("{}\r\n\r\n", lines.join("\r\n")).into_bytes();
    out.extend_from_slice(body);
    out
}

/// Writes a SIP request (`serializeSipRequest`), with a Content-Length of the
/// body's size unless one is among `headers`.
pub fn serialize_sip_request(
    method: &str,
    request_uri: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Vec<u8> {
    serialize(format!("{method} {request_uri} SIP/2.0"), headers, body)
}

/// Writes a SIP response (`serializeSipResponse`).
pub fn serialize_sip_response(
    status_code: u16,
    reason_phrase: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Vec<u8> {
    serialize(
        format!("SIP/2.0 {status_code} {reason_phrase}"),
        headers,
        body,
    )
}

fn find_bytes(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    haystack
        .get(from..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|position| position + from)
}

/// The Content-Length of a message's header text, as
/// `/^(?:content-length|l)\s*:\s*(\d+)/im` finds it: the first line that
/// starts with the name (any case), then a colon, then digits.
fn declared_content_length(head: &str) -> u64 {
    let mut line_start = true;
    for (index, ch) in head.char_indices() {
        if line_start {
            let rest = &head[index..];
            for name in ["content-length", "l"] {
                if !starts_with_ignore_case(rest, name) {
                    continue;
                }
                let after_name = skip_whitespace(&rest[name.len()..]);
                let Some(after_colon) = after_name.strip_prefix(':') else {
                    continue;
                };
                let digits = skip_whitespace(after_colon);
                let end = digits
                    .bytes()
                    .position(|byte| !byte.is_ascii_digit())
                    .unwrap_or(digits.len());
                if end > 0 {
                    return digits[..end].parse::<u64>().unwrap_or(u64::MAX);
                }
            }
        }
        line_start = is_line_terminator(ch);
    }
    0
}

/// Cuts the complete messages off the front of a TCP or TLS stream
/// (`extractSipStreamMessages`): CRLF keep-alives (RFC 5626) are skipped, and
/// what is left of an incomplete message is returned to be completed.
///
/// A complete message that does not parse is dropped, and the stream goes on
/// after it; the Node.js gateway threw out of its socket's handler there.
pub fn extract_sip_stream_messages(buffer: &[u8]) -> (Vec<SipMessage>, Vec<u8>) {
    let mut messages = Vec::new();
    let mut offset = 0;

    while offset < buffer.len() {
        while buffer
            .get(offset)
            .is_some_and(|byte| *byte == b'\r' || *byte == b'\n')
        {
            offset += 1;
        }
        if offset >= buffer.len() {
            break;
        }

        let Some(separator) = find_bytes(buffer, b"\r\n\r\n", offset) else {
            break;
        };
        let head = String::from_utf8_lossy(&buffer[offset..separator]);
        let content_length = declared_content_length(&head);
        let total_end = u64::try_from(separator + 4)
            .unwrap_or(u64::MAX)
            .saturating_add(content_length);
        if total_end > buffer.len() as u64 {
            break;
        }
        // At most the buffer's length.
        let total_end = total_end as usize;
        if let Ok(message) = parse_sip_message(&buffer[offset..total_end]) {
            messages.push(message);
        }
        offset = total_end;
    }

    let remainder = buffer.get(offset..).unwrap_or_default().to_vec();
    (messages, remainder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_lines_read_as_the_regular_expressions_read_them() {
        assert_eq!(
            parse_status_line("SIP/2.0 200 OK"),
            Some((200, "OK".to_string()))
        );
        assert_eq!(
            parse_status_line("sip/2.0 2000 OK"),
            Some((200, "0 OK".to_string()))
        );
        assert_eq!(parse_status_line("SIP/2.0 486"), Some((486, String::new())));
        assert_eq!(parse_status_line("SIP/2.0200 OK"), None);
        assert_eq!(parse_status_line("SIP/2.0 20 OK"), None);
        assert_eq!(parse_status_line("SIP/2.0 200 O\rK"), None);
        assert_eq!(
            parse_request_line("invite sip:1@a SIP/2.0"),
            Some(("INVITE".to_string(), "sip:1@a".to_string()))
        );
        assert_eq!(parse_request_line("INVITE sip:1@a sip:2@b SIP/2.0"), None);
        assert_eq!(parse_request_line("X-FOO sip:1@a SIP/2.0"), None);
    }

    #[test]
    fn tags_cseqs_and_content_lengths() {
        assert_eq!(extract_tag_from_header(Some("<sip:a@b>;tag=xyz")), "xyz");
        assert_eq!(extract_tag_from_header(Some("<sip:a@b>; TAG=Q1;x=y")), "Q1");
        assert_eq!(extract_tag_from_header(Some("<sip:a@b;tag=>;tag=z")), "z");
        assert_eq!(extract_tag_from_header(Some("<sip:a@b>")), "");
        assert_eq!(extract_tag_from_header(None), "");
        assert_eq!(
            parse_cseq_header(Some(" 12 invite")),
            Some((12, "INVITE".to_string()))
        );
        assert_eq!(parse_cseq_header(Some("12INVITE")), None);
        assert_eq!(parse_cseq_header(Some("INVITE")), None);
        assert_eq!(declared_content_length("SIP/2.0 200 OK\r\nl: 12"), 12);
        assert_eq!(
            declared_content_length("SIP/2.0 200 OK\r\nContent-Length :7x"),
            7
        );
        assert_eq!(declared_content_length("SIP/2.0 200 OK\r\nLorem: 5"), 0);
    }
}
