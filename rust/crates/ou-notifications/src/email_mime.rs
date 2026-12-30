//! The email as nodemailer 10 writes it for Node's MailService: its MIME message
//! (`MailComposer`, `MimeNode`), the SMTP envelope it is sent with, and the DATA an
//! SMTP server reads (`DataStream`) - byte for byte, so an SMTP server and Mailgun's
//! `messages.mime` get from Rust what they get from Node.

use crate::email::EmailFileAttachment;
use crate::email_address_list::{parse_address_list, AddressEntry};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_markdown::EmailInlineImage;
use rand::RngCore as _;
use std::collections::{BTreeMap, HashSet};

/// What nodemailer is handed for one email, as MailService and `MimeMessage.compose`
/// hand it: the sender as `{ name, address }`, the recipient, those copied and where a
/// reply goes, the subject, the text and HTML alternatives, and the parts.
#[derive(Debug, Clone, Copy)]
pub struct MimeMail<'a> {
    /// The sender's display name, already on one line; empty for none.
    pub from_name: &'a str,
    /// The sender's address, or, without a name, a `From` as [`parse_address_list`] reads one.
    pub from_address: &'a str,
    /// Who the email goes to, as [`parse_address_list`] reads a `To`.
    pub to: &'a str,
    /// The addresses copied (`Cc`), each once.
    pub cc: &'a [String],
    /// Where a reply goes (`Reply-To`).
    pub reply_to: Option<&'a str>,
    /// The subject as given; a line break in it is written as a space.
    pub subject: &'a str,
    /// The text alternative; empty for none.
    pub text: &'a str,
    /// The HTML alternative; empty for none.
    pub html: &'a str,
    /// Images the HTML shows by `cid:`, related to it.
    pub inline_images: &'a [EmailInlineImage],
    /// Files the email carries, attached.
    pub attachments: &'a [EmailFileAttachment],
    /// Headers of the message's own, written before the others.
    pub headers: &'a BTreeMap<String, String>,
}

/// What nodemailer draws at random for each message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MimeIds {
    /// The 16 hex digits every multipart boundary of the message shares
    /// (`baseBoundary`).
    pub base_boundary: String,
    /// The Message-ID before its `@`: 8, 4, 4, 4 and 12 hex digits joined by hyphens.
    pub message_id_local: String,
}

impl MimeIds {
    /// New random ids, drawn as nodemailer draws them.
    pub fn random() -> Self {
        let mut bytes = [0u8; 24];
        rand::thread_rng().fill_bytes(&mut bytes);
        let hex = hex::encode(bytes);
        Self {
            base_boundary: hex[..16].to_owned(),
            message_id_local: format!(
                "{}-{}-{}-{}-{}",
                &hex[16..24],
                &hex[24..28],
                &hex[28..32],
                &hex[32..36],
                &hex[36..48]
            ),
        }
    }
}

/// A composed message and the envelope it is sent with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposedMessage {
    /// The RFC 5322 message, CRLF line breaks between its headers.
    pub message: String,
    /// Its `Message-ID`, angle brackets included.
    pub message_id: String,
    /// The envelope sender (`MAIL FROM`).
    pub envelope_from: String,
    /// The envelope recipients (`RCPT TO`): the recipient and those copied, each once.
    pub envelope_to: Vec<String>,
}

/// The `Date` header nodemailer writes: `toUTCString()` with `+0000` for `GMT`.
pub fn mime_date(now: DateTime<Utc>) -> String {
    now.format("%a, %d %b %Y %H:%M:%S +0000").to_string()
}

/// The email `mail` as nodemailer composes it at `now` with `ids`.
pub fn compose_mime(mail: &MimeMail<'_>, now: DateTime<Utc>, ids: &MimeIds) -> ComposedMessage {
    let mut ids_given = 0usize;
    let mut root = build_tree(mail, &mut ids_given);
    for (key, value) in mail.headers {
        let key = normalize_header_key(key);
        if !key.is_empty() {
            root.headers.push(Header::raw(&key, value));
        }
    }

    let sender = if mail.from_name.is_empty() {
        parse_address_list(mail.from_address)
    } else {
        vec![AddressEntry {
            name: mail.from_name.to_owned(),
            address: mail.from_address.to_owned(),
            group: None,
        }]
    };
    let copied: Vec<AddressEntry> = mail
        .cc
        .iter()
        .map(|address| AddressEntry {
            address: address.clone(),
            ..AddressEntry::default()
        })
        .collect();
    let mut senders = Mailboxes::default();
    let mut recipients = Mailboxes::default();
    for (key, value) in [
        ("From", address_header(&sender, &mut senders)),
        (
            "To",
            address_header(&parse_address_list(mail.to), &mut recipients),
        ),
        ("Cc", address_header(&copied, &mut recipients)),
    ] {
        if !value.is_empty() {
            root.set_header(Header::prepared(key, value));
        }
    }
    let from_address = senders.addresses.into_iter().next().unwrap_or_default();
    let reply_to = mail
        .reply_to
        .map(normalize_address)
        .filter(|r| !r.is_empty());
    if let Some(reply_to) = reply_to {
        root.set_header(Header::prepared("Reply-To", mailbox("", &reply_to)));
    }
    if !mail.subject.is_empty() {
        root.set_header(Header::raw("Subject", mail.subject));
    }
    let domain = from_address.rsplit('@').next().filter(|d| !d.is_empty());
    let message_id = format!(
        "<{}@{}>",
        ids.message_id_local,
        domain.unwrap_or("localhost")
    );
    root.set_header(Header::raw("Message-ID", &message_id));

    let base = strip_controls(&format!("--_NmP-{}", ids.base_boundary));
    let mut message = String::new();
    root.stream(Some(&mime_date(now)), &base, &mut message);
    // `LastNewline`: the message ends with a line break.
    if !message.ends_with('\n') {
        message.push_str(if message.ends_with('\r') {
            "\n"
        } else {
            "\r\n"
        });
    }
    ComposedMessage {
        message,
        message_id,
        envelope_from: from_address,
        envelope_to: recipients.addresses,
    }
}

// ----------------------------------------------------------------------------
// The tree (MailComposer.compile)
// ----------------------------------------------------------------------------

/// What a part holds.
#[derive(Debug)]
enum Body {
    /// Nothing: a multipart node, or an empty alternative.
    None,
    /// Text, as given.
    Text(String),
    /// Bytes of a file.
    Bytes(Vec<u8>),
}

/// One header of a node, its key as nodemailer normalizes it.
#[derive(Debug, Clone)]
struct Header {
    key: String,
    value: String,
    /// Already written as the header needs (the address headers).
    prepared: bool,
}

impl Header {
    fn raw(key: &str, value: &str) -> Self {
        Self {
            key: key.to_owned(),
            value: value.to_owned(),
            prepared: false,
        }
    }

    fn prepared(key: &str, value: String) -> Self {
        Self {
            key: key.to_owned(),
            value,
            prepared: true,
        }
    }
}

/// One node of the MIME tree (`MimeNode`).
#[derive(Debug)]
struct Node {
    id: usize,
    headers: Vec<Header>,
    filename: Option<String>,
    body: Body,
    children: Vec<Node>,
}

/// One alternative or attachment before it is a node (`MailComposer` elements).
#[derive(Debug)]
struct Element {
    content_type: String,
    filename: Option<String>,
    cid: Option<String>,
    disposition: Option<&'static str>,
    base64_transfer: bool,
    body: Body,
    is_html: bool,
}

/// The next node id: nodes are numbered as they are made, the root first.
fn next_id(ids_given: &mut usize) -> usize {
    *ids_given += 1;
    *ids_given
}

/// The tree MailComposer builds for `mail`: `multipart/mixed` when there are files
/// beside the alternatives, `multipart/alternative` for text and HTML, and
/// `multipart/related` for the HTML and the images it shows.
fn build_tree(mail: &MimeMail<'_>, ids_given: &mut usize) -> Node {
    let mut alternatives: Vec<Element> = Vec::new();
    if !mail.text.is_empty() {
        alternatives.push(text_element("text/plain; charset=utf-8", mail.text, false));
    }
    if !mail.html.is_empty() {
        alternatives.push(text_element("text/html; charset=utf-8", mail.html, true));
    }
    let has_html = !mail.html.is_empty();

    let mut parts: Vec<Element> = mail
        .inline_images
        .iter()
        .map(|image| Element {
            content_type: or_octet_stream(&image.mime_type),
            filename: Some(image.file_name.clone()).filter(|f| !f.is_empty()),
            cid: Some(image.content_id.clone()),
            disposition: Some("inline"),
            base64_transfer: true,
            body: Body::Bytes(decode_base64(&image.base64)),
            is_html: false,
        })
        .collect();
    parts.extend(mail.attachments.iter().map(|file| Element {
        content_type: or_octet_stream(&file.mime_type),
        filename: Some(file.file_name.clone()).filter(|f| !f.is_empty()),
        cid: None,
        disposition: Some("attachment"),
        base64_transfer: true,
        body: Body::Bytes(decode_base64(&file.base64)),
        is_html: false,
    }));
    // A part without a file name is named as nodemailer names it.
    for (index, part) in parts.iter_mut().enumerate() {
        if part.filename.is_none() {
            part.filename = Some(format!(
                "attachment-{}.{}",
                index + 1,
                detect_extension(&part.content_type)
            ));
        }
    }
    let (related, attached): (Vec<Element>, Vec<Element>) = if has_html {
        parts.into_iter().partition(|part| part.cid.is_some())
    } else {
        (Vec::new(), parts)
    };

    let use_related = has_html && !related.is_empty();
    let use_alternative = alternatives.len() > 1;
    let use_mixed = attached.len() > 1 || (!alternatives.is_empty() && attached.len() == 1);
    let mut tree = Tree {
        alternatives,
        related,
        use_related,
    };

    if use_mixed {
        let mut node = multipart_node(next_id(ids_given), "multipart/mixed");
        if use_alternative {
            let alternative = tree.alternative(ids_given);
            node.children.push(alternative);
        } else if use_related {
            let related = tree.related(ids_given);
            node.children.push(related);
        }
        let singles = if use_alternative {
            Vec::new()
        } else {
            std::mem::take(&mut tree.alternatives)
        };
        // The HTML of a related part went into it already.
        for element in singles.into_iter().chain(attached) {
            node.children
                .push(content_node(next_id(ids_given), element));
        }
        node
    } else if use_alternative {
        tree.alternative(ids_given)
    } else if use_related {
        tree.related(ids_given)
    } else {
        let element = tree
            .alternatives
            .into_iter()
            .chain(attached)
            .next()
            .unwrap_or_else(|| text_element("text/plain", "", false));
        content_node(next_id(ids_given), element)
    }
}

/// The alternatives and the related parts, made into nodes as they are wanted.
struct Tree {
    alternatives: Vec<Element>,
    related: Vec<Element>,
    use_related: bool,
}

impl Tree {
    /// `multipart/alternative`, its HTML in `multipart/related` when it shows images.
    fn alternative(&mut self, ids_given: &mut usize) -> Node {
        let mut node = multipart_node(next_id(ids_given), "multipart/alternative");
        for element in std::mem::take(&mut self.alternatives) {
            if self.use_related && element.is_html {
                let related = self.related_with(Some(element), ids_given);
                node.children.push(related);
            } else {
                node.children
                    .push(content_node(next_id(ids_given), element));
            }
        }
        node
    }

    /// `multipart/related` of the HTML alternative and the images it shows.
    fn related(&mut self, ids_given: &mut usize) -> Node {
        let position = self.alternatives.iter().position(|e| e.is_html);
        let html = position.map(|at| self.alternatives.remove(at));
        self.related_with(html, ids_given)
    }

    fn related_with(&mut self, html: Option<Element>, ids_given: &mut usize) -> Node {
        let mut node = multipart_node(next_id(ids_given), "multipart/related; type=\"text/html\"");
        node.children
            .extend(html.map(|html| content_node(next_id(ids_given), html)));
        for element in std::mem::take(&mut self.related) {
            node.children
                .push(content_node(next_id(ids_given), element));
        }
        node
    }
}

fn text_element(content_type: &str, text: &str, is_html: bool) -> Element {
    Element {
        content_type: content_type.to_owned(),
        filename: None,
        cid: None,
        disposition: None,
        base64_transfer: false,
        body: Body::Text(text.to_owned()),
        is_html,
    }
}

/// The extension nodemailer gives a file it names itself (`detectExtension`), for
/// the types an email's images and files are; any other type gets nodemailer's
/// fallback, `txt` for text and `bin` for the rest.
fn detect_extension(content_type: &str) -> &'static str {
    let lower = content_type.trim().to_ascii_lowercase();
    match lower.as_str() {
        "image/png" => "png",
        "image/jpeg" => "jpeg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "text/csv" => "csv",
        "application/pdf" => "pdf",
        "application/octet-stream" => "*",
        _ if lower.starts_with("text/") => "txt",
        _ => "bin",
    }
}

/// A part's type, `application/octet-stream` when it was given none.
fn or_octet_stream(mime_type: &str) -> String {
    if mime_type.trim().is_empty() {
        "application/octet-stream".to_owned()
    } else {
        mime_type.to_owned()
    }
}

/// The bytes of a base64 text, as Node's `Buffer.from(text, "base64")` reads it:
/// up to the first `=`, the URL-safe `-` and `_` as `+` and `/`, anything else
/// not base64 skipped, and a last lone character or stray bits dropped.
pub(crate) fn decode_base64(text: &str) -> Vec<u8> {
    use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
    let lenient = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::RequireNone),
    );
    let mut clean: String = text
        .chars()
        .take_while(|c| *c != '=')
        .filter_map(|c| match c {
            '-' => Some('+'),
            '_' => Some('/'),
            c if c.is_ascii_alphanumeric() || c == '+' || c == '/' => Some(c),
            _ => None,
        })
        .collect();
    if clean.len() % 4 == 1 {
        clean.pop();
    }
    lenient.decode(clean).unwrap_or_default()
}

fn multipart_node(id: usize, content_type: &str) -> Node {
    Node {
        id,
        headers: vec![Header::raw("Content-Type", content_type)],
        filename: None,
        body: Body::None,
        children: Vec::new(),
    }
}

/// A node of one alternative or attachment (`_createContentNode`).
fn content_node(id: usize, element: Element) -> Node {
    let mut node = Node {
        id,
        headers: vec![Header::raw("Content-Type", &element.content_type)],
        filename: element.filename,
        body: element.body,
        children: Vec::new(),
    };
    if let Some(cid) = &element.cid {
        node.set_header(Header::raw(
            "Content-ID",
            &format!("<{}>", cid.replace(['<', '>'], "")),
        ));
    }
    if element.base64_transfer {
        node.set_header(Header::raw("Content-Transfer-Encoding", "base64"));
    }
    let is_text = element
        .content_type
        .to_ascii_lowercase()
        .starts_with("text/");
    if !is_text || element.disposition.is_some() {
        let image = element
            .content_type
            .to_ascii_lowercase()
            .starts_with("image/");
        let fallback = if element.cid.is_some() && image {
            "inline"
        } else {
            "attachment"
        };
        node.set_header(Header::raw(
            "Content-Disposition",
            element.disposition.unwrap_or(fallback),
        ));
    }
    node
}

// ----------------------------------------------------------------------------
// Writing a node (MimeNode.buildHeaders, MimeNode.stream)
// ----------------------------------------------------------------------------

impl Node {
    fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|h| h.key == key)
            .map(|h| h.value.as_str())
    }

    /// `setHeader`: the first header of the key takes the value, any other of it
    /// goes; a new key goes last.
    fn set_header(&mut self, header: Header) {
        match self.headers.iter().position(|h| h.key == header.key) {
            Some(at) => {
                let key = header.key.clone();
                self.headers[at] = header;
                let mut index = 0;
                self.headers.retain(|h| {
                    index += 1;
                    index - 1 <= at || h.key != key
                });
            }
            None => self.headers.push(header),
        }
    }

    /// How the content is written (`getTransferEncoding`): none without content, a
    /// file or an image in base64 (it is given that encoding), and text in the
    /// encoding a header names, else 7bit when it is plain with short lines, else
    /// quoted-printable or base64, whichever suits its letters.
    fn transfer_encoding(&self) -> Option<String> {
        let explicit = self
            .header("Content-Transfer-Encoding")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        match &self.body {
            Body::None => None,
            Body::Text(text) if text.is_empty() => None,
            Body::Bytes(_) => Some("base64".to_owned()),
            Body::Text(_) if explicit == "base64" || explicit == "quoted-printable" => {
                Some(explicit)
            }
            Body::Text(text) if is_plain_text(text) && !has_longer_lines(text) => {
                Some("7bit".to_owned())
            }
            Body::Text(text) => Some(
                if q_encoding_suits(text) {
                    "quoted-printable"
                } else {
                    "base64"
                }
                .to_owned(),
            ),
        }
    }

    /// The node's boundary, as `_handleContentType` leaves it after reading each of
    /// its `Content-Type` headers in turn: a multipart type keeps the boundary it
    /// names, else the one the node has, else its own; any other type has none.
    fn boundary(&self, base: &str) -> Option<String> {
        let mut boundary: Option<String> = None;
        for header in self.headers.iter().filter(|h| h.key == "Content-Type") {
            let (value, params) = parse_header_value(&header.value);
            boundary = is_multipart(&value).then(|| {
                params
                    .into_iter()
                    .find(|(key, value)| key == "boundary" && !value.is_empty())
                    .map(|(_, named)| named)
                    .or_else(|| boundary.take())
                    .unwrap_or_else(|| format!("{base}-Part_{}", self.id))
            });
        }
        boundary
    }

    /// The header block (`buildHeaders`); `date` is set for the root.
    fn build_headers(&mut self, date: Option<&str>, base: &str) -> String {
        if let Some(encoding) = self.transfer_encoding() {
            self.set_header(Header::raw("Content-Transfer-Encoding", &encoding));
        }
        if let Some(date) = date {
            if self.header("Date").is_none() {
                self.set_header(Header::raw("Date", date));
            }
            if self.header("MIME-Version").is_none() {
                self.set_header(Header::raw("MIME-Version", "1.0"));
            }
            for index in (0..self.headers.len().saturating_sub(1)).rev() {
                if self.headers[index].key == "Content-Type" {
                    let header = self.headers.remove(index);
                    self.headers.push(header);
                }
            }
        }
        let boundary = self.boundary(base);
        let lines: Vec<String> = self
            .headers
            .iter()
            .filter_map(|header| {
                let value = if header.prepared {
                    header.value.clone()
                } else {
                    self.header_value(header, boundary.as_deref())
                };
                (!value.trim().is_empty())
                    .then(|| fold_header_line(&format!("{}: {value}", header.key)))
            })
            .collect();
        lines.join("\r\n")
    }

    /// One header's value as written (`buildHeaders`, `encodeHeaderValue`).
    fn header_value(&self, header: &Header, boundary: Option<&str>) -> String {
        match header.key.as_str() {
            "Content-Disposition" => {
                let (value, mut params) = parse_header_value(&header.value);
                if let Some(filename) = &self.filename {
                    set_param(&mut params, "filename", filename);
                }
                without_line_breaks(&build_header_value(&value, &params))
            }
            "Content-Type" => {
                let (value, mut params) = parse_header_value(&header.value);
                let value = strip_controls(&value);
                if let Some(boundary) = boundary.filter(|_| is_multipart(&value)) {
                    if !params
                        .iter()
                        .any(|(k, v)| k == "boundary" && !strip_controls(v).is_empty())
                    {
                        set_param(&mut params, "boundary", boundary);
                    }
                }
                let non_ascii_text = matches!(&self.body, Body::Text(text) if !text.is_ascii());
                if is_text_plain(&value) && non_ascii_text {
                    set_param(&mut params, "charset", "utf-8");
                }
                if self.filename.is_some() {
                    params.retain(|(key, _)| {
                        let key = key.to_ascii_lowercase();
                        !(key == "name" || key.starts_with("name*"))
                    });
                }
                let mut written = build_header_value(&value, &params);
                if let Some(filename) = &self.filename {
                    written.push_str("; name=");
                    written.push_str(&name_param(filename));
                }
                without_line_breaks(&written)
            }
            "Message-ID" | "In-Reply-To" => {
                let mut value: String = without_line_breaks(&header.value)
                    .chars()
                    .filter(|c| !is_header_control(*c))
                    .collect();
                if !value.starts_with('<') {
                    value.insert(0, '<');
                }
                if !value.ends_with('>') {
                    value.push('>');
                }
                value
            }
            _ => encode_header_text(&without_line_breaks(&header.value)),
        }
    }

    /// Writes the node, its content and its children into `out` (`stream`).
    fn stream(&mut self, date: Option<&str>, base: &str, out: &mut String) {
        let encoding = self.transfer_encoding();
        out.push_str(&self.build_headers(date, base));
        out.push_str("\r\n\r\n");
        let content: &[u8] = match &self.body {
            Body::None => &[],
            Body::Text(text) => text.as_bytes(),
            Body::Bytes(bytes) => bytes,
        };
        if !content.is_empty() {
            match encoding.as_deref() {
                Some("base64") => out.push_str(&wrap_base64(&STANDARD.encode(content))),
                Some("quoted-printable") => out.push_str(&qp_wrap(&qp_encode(content), 76)),
                _ => out.push_str(&String::from_utf8_lossy(content)),
            }
        }
        if let Some(boundary) = self.boundary(base) {
            for (index, child) in self.children.iter_mut().enumerate() {
                if index > 0 {
                    out.push_str("\r\n");
                }
                out.push_str("--");
                out.push_str(&boundary);
                out.push_str("\r\n");
                child.stream(None, base, out);
            }
            out.push_str("\r\n--");
            out.push_str(&boundary);
            out.push_str("--\r\n");
        }
    }
}

/// Whether a type is multipart (`/^multipart\//i`), controls left out.
fn is_multipart(value: &str) -> bool {
    strip_controls(value)
        .trim()
        .to_ascii_lowercase()
        .starts_with("multipart/")
}

/// Whether a type is `text/plain` as nodemailer checks it (`/^text\/plain\b/`).
fn is_text_plain(value: &str) -> bool {
    value.strip_prefix("text/plain").is_some_and(|rest| {
        rest.chars()
            .next()
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
    })
}

/// A header key as nodemailer writes it (`_normalizeHeaderKey`): without blanks,
/// controls and colons, lowercased, then each word capitalized, a first `MIME`,
/// `DKIM`, `ARC` or `BIMI` and a last `SPF`, `FBL`, `ID` or `MD5` upper case.
fn normalize_header_key(key: &str) -> String {
    let lower = key
        .chars()
        .filter(|c| !(c.is_whitespace() || *c <= ' ' || *c == '\u{7f}' || *c == ':'))
        .collect::<String>()
        .to_lowercase();
    if lower == "x-smtpapi" {
        return "X-SMTPAPI".to_owned();
    }
    let words: Vec<&str> = lower.split('-').collect();
    let last = words.len() - 1;
    let mut written: Vec<String> = Vec::with_capacity(words.len());
    for (index, word) in words.into_iter().enumerate() {
        let acronym = ["mime", "dkim", "arc", "bimi"].into_iter().find(|w| {
            word.strip_prefix(w).is_some_and(|rest| {
                !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            })
        });
        let word = match acronym {
            Some(acronym) if index == 0 => {
                format!("{}{}", acronym.to_uppercase(), &word[acronym.len()..])
            }
            _ if index > 0 && index == last && ["spf", "fbl", "id", "md5"].contains(&word) => {
                word.to_uppercase()
            }
            _ if word.starts_with(|c: char| c.is_ascii_lowercase()) => {
                format!("{}{}", word[..1].to_uppercase(), &word[1..])
            }
            _ => word.to_owned(),
        };
        written.push(word);
    }
    let written = written.join("-");
    if written.eq_ignore_ascii_case("content-features") {
        "Content-features".to_owned()
    } else {
        written
    }
}

// ----------------------------------------------------------------------------
// Header text (mime-funcs)
// ----------------------------------------------------------------------------

/// Each line break (`\r\n`, `\r` or `\n`) as one space, as nodemailer writes a
/// header value.
fn without_line_breaks(value: &str) -> String {
    value.replace("\r\n", " ").replace(['\r', '\n'], " ")
}

/// The control characters nodemailer will not write in a header as they are.
fn is_header_control(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}')
}

/// `value` without control characters or DEL.
fn strip_controls(value: &str) -> String {
    value.chars().filter(|c| !(c.is_ascii_control())).collect()
}

/// Unstructured header text (`_encodeHeaderText`): with a control character, or with
/// a quote or anything beyond ASCII, all of it as encoded words; else as it is.
pub(crate) fn encode_header_text(value: &str) -> String {
    let as_words = value
        .chars()
        .any(|c| is_header_control(c) || c == '"' || !c.is_ascii());
    if as_words {
        encoded_words(value, q_encoding_suits(value))
    } else {
        value.to_owned()
    }
}

/// Whether nodemailer writes `text` as `Q` encoded words rather than `B`
/// (`MimeNode._getTextEncoding`): when its Latin letters outnumber its UTF-16
/// units that are control characters or not ASCII.
pub(crate) fn q_encoding_suits(text: &str) -> bool {
    let (mut latin, mut other) = (0usize, 0usize);
    for unit in text.encode_utf16() {
        match unit {
            0x41..=0x5a | 0x61..=0x7a => latin += 1,
            0x00..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0x80.. => other += 1,
            _ => {}
        }
    }
    other < latin
}

/// One character as `Q` text, restricted to what a phrase may hold (RFC 2047
/// 5(3)): letters, digits and `!*+-/` as they are, a space as `_`, and each
/// byte of anything else as `=XX`.
fn q_encoded(ch: char) -> String {
    match ch {
        'A'..='Z' | 'a'..='z' | '0'..='9' | '!' | '*' | '+' | '-' | '/' => ch.to_string(),
        ' ' => "_".to_owned(),
        _ => ch
            .to_string()
            .bytes()
            .map(|b| format!("={b:02X}"))
            .collect(),
    }
}

/// `text` as RFC 2047 encoded words, `Q` if `q` else `B`, as nodemailer writes
/// them (`mimeFuncs.encodeWord(text, encoding, 52)`): words of whole characters,
/// at most 52 characters each, separated by a space.
pub(crate) fn encoded_words(text: &str, q: bool) -> String {
    // 52 less the 12 of `=?UTF-8?Q?` and `?=`: 40 characters of `Q` text, or
    // 30 bytes of text, which base64 writes in 40.
    let budget = if q { 40 } else { 30 };
    let mut words = vec![String::new()];
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        let line_ends = chars.peek().is_none_or(|next| matches!(next, '\r' | '\n'));
        let piece = if !q {
            ch.to_string()
        } else if matches!(ch, ' ' | '\t') && line_ends {
            // Quoted-printable first, which writes a blank ending the text or a
            // line as `=20` (`=09`).
            format!("={:02X}", u32::from(ch))
        } else {
            q_encoded(ch)
        };
        match words.last_mut() {
            Some(word) if word.len() + piece.len() <= budget => word.push_str(&piece),
            _ => words.push(piece),
        }
    }
    let words: Vec<String> = words
        .into_iter()
        .map(|word| {
            if q {
                format!("=?UTF-8?Q?{word}?=")
            } else {
                format!("=?UTF-8?B?{}?=", STANDARD.encode(word))
            }
        })
        .collect();
    words.join(" ")
}

/// A header line folded as nodemailer folds every one (`mimeFuncs.foldLines(line,
/// 76)`): while 76 or more characters are left, it breaks before the last run of
/// blanks among the next 76, or, with none there but at their start, after the
/// word running past them.
pub(crate) fn fold_header_line(line: &str) -> String {
    const WIDTH: usize = 76;
    let blank = |c: &char| c.is_whitespace();
    let chars: Vec<char> = line.chars().collect();
    let mut folded = String::new();
    let mut pos = 0;
    while chars.len() - pos >= WIDTH {
        let window = &chars[pos..pos + WIDTH];
        let run_start = window.iter().rposition(blank).map(|last| {
            window[..last]
                .iter()
                .rposition(|c| !blank(c))
                .map_or(0, |i| i + 1)
        });
        let cut = match run_start {
            Some(start) if start > 0 => start,
            _ => {
                WIDTH
                    + chars[pos + WIDTH..]
                        .iter()
                        .take_while(|c| !blank(c))
                        .count()
            }
        };
        folded.extend(&chars[pos..pos + cut]);
        pos += cut;
        if pos < chars.len() {
            folded.push_str("\r\n");
        }
    }
    folded.extend(&chars[pos..]);
    folded
}

/// `text` as an RFC 5322 quoted string, its quotes and backslashes escaped
/// (`mimeFuncs.quoteString`).
pub(crate) fn quoted_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `text` as JavaScript's `JSON.stringify` writes a string.
fn json_quote(text: &str) -> String {
    serde_json::Value::String(text.to_owned()).to_string()
}

/// A display name as nodemailer writes it in an address header
/// (`MimeNode._encodeAddressName`): letters, digits, `_` and spaces as they
/// are, any other printable ASCII in quotes, and anything else as encoded
/// words, outside quotes, where a reader decodes them (RFC 2047 5(3)).
pub(crate) fn address_header_name(name: &str) -> String {
    if name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ' ')
    {
        name.to_owned()
    } else if name.chars().all(|c| matches!(c, ' '..='~')) {
        quoted_string(name)
    } else {
        encoded_words(name, q_encoding_suits(name))
    }
}

/// A mailbox in an address header (`_convertAddresses`): `name <address>`, or the
/// address alone, in angle brackets unless it is plain.
fn mailbox(name: &str, address: &str) -> String {
    if !name.is_empty() {
        return format!("{} <{address}>", address_header_name(name));
    }
    let plain = |part: &str| {
        !part.is_empty()
            && !part
                .chars()
                .any(|c| c.is_whitespace() || "\"(),:;<>@[\\]".contains(c))
    };
    match address.split_once('@') {
        Some((user, domain)) if plain(user) && plain(domain) => address.to_owned(),
        _ => format!("<{address}>"),
    }
}

/// The addresses of a header or an envelope, each once.
#[derive(Debug, Default)]
struct Mailboxes {
    addresses: Vec<String>,
    seen: HashSet<String>,
}

/// `entries` as an address header holds them (`_convertAddresses`), their addresses added to
/// `mailboxes`. An entry with no address is left out of the header and the envelope alike.
fn address_header(entries: &[AddressEntry], mailboxes: &mut Mailboxes) -> String {
    let mut values = Vec::new();
    for entry in entries {
        if let Some(members) = &entry.group {
            let name = address_header_name(&entry.name);
            values.push(format!("{name}:{};", address_header(members, mailboxes)));
            continue;
        }
        let address = normalize_address(&entry.address);
        if !address.is_empty() {
            values.push(mailbox(&entry.name, &address));
            if mailboxes.seen.insert(address.clone()) {
                mailboxes.addresses.push(address);
            }
        }
    }
    values.join(", ")
}

/// An address as nodemailer writes it (`_normalizeAddress`): controls and angle
/// brackets gone, the domain lowercased and in its ASCII form (`domainToASCII`,
/// punycode beyond ASCII), and a local part that is no dot-atom quoted.
pub(crate) fn normalize_address(address: &str) -> String {
    let mut cleaned = String::with_capacity(address.len());
    let mut in_run = false;
    for c in address.chars() {
        if c.is_ascii_control() || c == '<' || c == '>' {
            if !in_run {
                cleaned.push(' ');
            }
            in_run = true;
        } else {
            cleaned.push(c);
            in_run = false;
        }
    }
    let address = cleaned.trim();
    if address.is_empty() {
        return String::new();
    }
    let literal_at = address
        .ends_with(']')
        .then(|| address.rfind("@["))
        .flatten()
        .filter(|at| {
            !address[at + 2..address.len() - 1]
                .chars()
                .any(|c| matches!(c, '[' | ']' | '\\'))
        });
    let Some(at) = literal_at.or_else(|| address.rfind('@')) else {
        return normalize_local_part(address);
    };
    let (user, domain) = (&address[..at], &address[at + 1..]);
    let domain = domain.to_lowercase();
    let unicode = !user.is_ascii();
    format!(
        "{}@{}",
        normalize_local_part(user),
        normalize_domain(&domain, unicode)
    )
}

/// A domain in the form nodemailer writes it (`normalizeDomain`): what the WHATWG
/// URL parser makes of it (`domainToASCII`, punycode beyond ASCII), or for an
/// SMTPUTF8 address its U-labels; as it is when it is no host name.
fn normalize_domain(domain: &str, unicode: bool) -> String {
    match url::Host::parse(domain) {
        // The U-labels of a domain given in them are the domain as given.
        Ok(url::Host::Domain(_)) if unicode => domain.to_owned(),
        Ok(url::Host::Domain(ascii)) => ascii,
        Ok(url::Host::Ipv4(ip)) => ip.to_string(),
        _ => domain.to_owned(),
    }
}

/// A local part as nodemailer writes it: a dot-atom or a quoted string as it is,
/// anything else quoted.
fn normalize_local_part(user: &str) -> String {
    let atext =
        |c: char| c.is_ascii_alphanumeric() || !c.is_ascii() || "!#$%&'*+-/=?^_`{|}~".contains(c);
    let dot_atom = user
        .split('.')
        .all(|w| !w.is_empty() && w.chars().all(atext));
    if dot_atom || is_quoted_string(user) {
        user.to_owned()
    } else {
        quoted_string(user)
    }
}

/// `"..."` of plain characters and backslash pairs (`QUOTED_STRING`).
fn is_quoted_string(value: &str) -> bool {
    let Some(inner) = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .filter(|_| value.len() >= 2)
    else {
        return false;
    };
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return false,
            '\\' if chars.next().is_none() => return false,
            _ => {}
        }
    }
    true
}

// ----------------------------------------------------------------------------
// Header parameters (parseHeaderValue, buildHeaderValue, buildHeaderParam)
// ----------------------------------------------------------------------------

/// A structured header value and its parameters, keys lowercased, the first of a
/// key kept (`parseHeaderValue`), for the plain values MailService gives.
fn parse_header_value(value: &str) -> (String, Vec<(String, String)>) {
    let mut pieces = split_unquoted(value, ';').into_iter();
    let head = pieces.next().unwrap_or_default().trim().to_owned();
    let mut params: Vec<(String, String)> = Vec::new();
    for piece in pieces {
        let (key, raw) = piece.split_once('=').unwrap_or((piece.as_str(), ""));
        let key = key.trim().to_lowercase();
        let raw = raw.trim();
        let value = match raw.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
            Some(inner) => unescape_quoted(inner),
            None => raw.to_owned(),
        };
        if !key.is_empty() && !params.iter().any(|(k, _)| *k == key) {
            params.push((key, value));
        }
    }
    (head, params)
}

/// `value` split at each `separator` outside quotes.
fn split_unquoted(value: &str, separator: char) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut piece = String::new();
    let (mut quoted, mut escaped) = (false, false);
    for c in value.chars() {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if c == separator && !quoted {
            pieces.push(std::mem::take(&mut piece));
            continue;
        }
        piece.push(c);
    }
    pieces.push(piece);
    pieces
}

/// A quoted string's text, its backslash pairs undone.
fn unescape_quoted(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            out.extend(chars.next());
        } else {
            out.push(c);
        }
    }
    out
}

/// Sets parameter `key` to `value`, in its place if it is there, else last.
fn set_param(params: &mut Vec<(String, String)>, key: &str, value: &str) {
    match params.iter_mut().find(|(k, _)| k == key) {
        Some(param) => param.1 = value.to_owned(),
        None => params.push((key.to_owned(), value.to_owned())),
    }
}

/// Whether a parameter value goes as it is (`isPlainParamValue`): no control
/// character, quote, anything beyond ASCII, or what looks like an encoded word.
fn is_plain_param_value(value: &str) -> bool {
    !value
        .chars()
        .any(|c| c.is_ascii_control() || c == '"' || !c.is_ascii())
        && !value.contains("=?")
}

/// Whether a plain parameter value needs quotes (`/[\s'"\\;:/=(),<>@[\]?]|^-/`).
fn param_needs_quotes(value: &str) -> bool {
    value.starts_with('-')
        || value
            .chars()
            .any(|c| c.is_whitespace() || "'\"\\;:/=(),<>@[]?".contains(c))
}

/// A structured value and its parameters as nodemailer writes them
/// (`buildHeaderValue`): a plain value under 75 characters as it is or quoted, any
/// other as RFC 2231 sections.
fn build_header_value(value: &str, params: &[(String, String)]) -> String {
    let mut written: Vec<String> = Vec::new();
    for (key, param) in params {
        let key = strip_controls(key);
        if !is_plain_param_value(param) || param.encode_utf16().count() >= 75 {
            for (section_key, section) in header_param_sections(&key, param) {
                // `/[\s"\\;:/=(),<>@[\]?]|^[-']|'$/` for a section.
                let quote = !section_key.ends_with('*')
                    && (section.starts_with(['-', '\''])
                        || section.ends_with('\'')
                        || section
                            .chars()
                            .any(|c| c.is_whitespace() || "\"\\;:/=(),<>@[]?".contains(c)));
                let section = if quote { json_quote(&section) } else { section };
                written.push(format!("{section_key}={section}"));
            }
        } else if param.is_empty() || param_needs_quotes(param) {
            written.push(format!("{key}={}", json_quote(param)));
        } else {
            written.push(format!("{key}={param}"));
        }
    }
    let value = strip_controls(value);
    if written.is_empty() {
        value
    } else {
        format!("{value}; {}", written.join("; "))
    }
}

/// The RFC 2231 sections of parameter `key` (`buildHeaderParam(key, value, 50)`):
/// a plain value in lines of 50 characters, any other percent-encoded.
fn header_param_sections(key: &str, value: &str) -> Vec<(String, String)> {
    let sections: Vec<(String, bool)> = if is_plain_param_value(value) {
        let chars: Vec<char> = value.chars().collect();
        chars
            .chunks(50)
            .map(|chunk| (chunk.iter().collect(), false))
            .collect()
    } else {
        rfc2231_sections(value)
    };
    sections
        .into_iter()
        .enumerate()
        .map(|(index, (text, encoded))| {
            let star = if encoded { "*" } else { "" };
            (format!("{key}*{index}{star}"), text)
        })
        .collect()
}

/// One character as RFC 2231 extended text (nodemailer's
/// `safeEncodeURIComponent`): `A-Z a-z 0-9 - _ . ! ~` as they are, each byte
/// of anything else as `%XX`.
fn percent_encoded(ch: char) -> String {
    if ch.is_ascii_alphanumeric() || "-_.!~".contains(ch) {
        ch.to_string()
    } else {
        ch.to_string()
            .bytes()
            .map(|b| format!("%{b:02X}"))
            .collect()
    }
}

/// `value` as the RFC 2231 sections nodemailer splits a parameter into
/// (`mimeFuncs.buildHeaderParam(key, value, 50)`), each with whether it is
/// percent-encoded: under 50 characters a section, the first one encoded and
/// marked `utf-8''`; a section begun on a character that needs no encoding
/// stays plain until one that does, which either starts a new section or, if
/// the plain one has room, has it written again encoded.
fn rfc2231_sections(value: &str) -> Vec<(String, bool)> {
    const MAX: usize = 50;
    let chars: Vec<char> = value.chars().collect();
    let mut sections = Vec::new();
    let mut line = String::from("utf-8''");
    let mut encoded = true;
    let mut line_start = 0;
    let mut i = 0;
    while let Some(&ch) = chars.get(i) {
        let raw = ch.to_string();
        let piece = if !encoded && ch == ' ' {
            raw.clone()
        } else {
            percent_encoded(ch)
        };
        if !encoded && piece != raw {
            let plain_as_encoded: usize = line.chars().map(|c| percent_encoded(c).len()).sum();
            encoded = true;
            if plain_as_encoded + piece.len() >= MAX {
                sections.push((std::mem::take(&mut line), false));
            } else {
                line.clear();
                i = line_start;
                continue;
            }
        }
        if line.len() + piece.len() >= MAX {
            sections.push((std::mem::take(&mut line), encoded));
            line = if ch == ' ' {
                raw.clone()
            } else {
                percent_encoded(ch)
            };
            encoded = line != raw;
            line_start = i;
        } else {
            line.push_str(&piece);
        }
        i += 1;
    }
    // Never empty: every pass leaves a character in it.
    sections.push((line, encoded));
    sections
}

/// The `name` parameter of a part's `Content-Type`: the file name, as encoded words
/// when it holds a control character (tab and line breaks included), DEL, a quote
/// or anything beyond ASCII, quoted when it is encoded or needs quotes.
fn name_param(filename: &str) -> String {
    let param = if filename
        .chars()
        .any(|c| c.is_ascii_control() || c == '"' || !c.is_ascii())
    {
        encoded_words(filename, q_encoding_suits(filename))
    } else {
        filename.to_owned()
    };
    if param != filename || param_needs_quotes(&param) {
        json_quote(&param)
    } else {
        param
    }
}

// ----------------------------------------------------------------------------
// Content (mime-funcs, qp, base64)
// ----------------------------------------------------------------------------

/// Whether text is plain (`isPlainText`): no control character but tab, LF and
/// CR, and nothing beyond ASCII.
fn is_plain_text(value: &str) -> bool {
    !value.chars().any(|c| {
        !c.is_ascii() || matches!(c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}')
    })
}

/// Whether a line of text is longer than 76 characters, or the text longer than
/// 128 KiB (`hasLongerLines(value, 76)`).
fn has_longer_lines(value: &str) -> bool {
    value.len() > 128 * 1024 || value.split(['\n', '\r']).any(|line| line.len() > 76)
}

/// Base64 text in lines of 76 characters joined by CRLF, as nodemailer's encoder
/// writes it: no line break after the last.
pub(crate) fn wrap_base64(b64: &str) -> String {
    let bytes = b64.as_bytes();
    let lines: Vec<&str> = bytes
        .chunks(76)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or_default())
        .collect();
    lines.join("\r\n")
}

/// Bytes as quoted-printable text (`qp.encode`): printable ASCII but `=`, tab, CR
/// and LF as they are, a blank before a line break or the end as `=20` (`=09`),
/// anything else as `=XX`.
fn qp_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() + bytes.len() / 2);
    for (index, &byte) in bytes.iter().enumerate() {
        let following = bytes.get(index + 1).copied();
        let literal = matches!(byte, 0x09 | 0x0a | 0x0d | 0x20..=0x3c | 0x3e..=0x7e);
        let blank_before_break =
            matches!(byte, 0x20 | 0x09) && matches!(following, None | Some(0x0a) | Some(0x0d));
        if literal && !blank_before_break {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("={byte:02X}"));
        }
    }
    out
}

fn is_hex(byte: u8) -> bool {
    byte.is_ascii_hexdigit()
}

/// Whether `line` ends with `=XX`.
fn ends_with_escape(line: &[u8]) -> bool {
    line.len() >= 3
        && line[line.len() - 3] == b'='
        && is_hex(line[line.len() - 2])
        && is_hex(line[line.len() - 1])
}

/// Quoted-printable text with soft line breaks every `line_length` characters at
/// most (nodemailer's `qp.wrap`), breaking after a blank or punctuation near the
/// end of a line when there is one, and never inside an escape or a character's
/// bytes. `text` is ASCII, as quoted-printable text is.
pub fn qp_wrap(text: &str, line_length: usize) -> String {
    let s = text.as_bytes();
    let len = s.len();
    if len <= line_length {
        return text.to_owned();
    }
    let margin = line_length / 3;
    let mut result: Vec<u8> = Vec::with_capacity(len + len / 25);
    let mut pos = 0;
    while pos < len {
        let window = &s[pos..(pos + line_length).min(len)];
        if let Some(at) = window.windows(2).position(|w| w == b"\r\n") {
            result.extend_from_slice(&window[..at + 2]);
            pos += at + 2;
            continue;
        }
        if window.last() == Some(&b'\n') {
            result.extend_from_slice(window);
            pos += window.len();
            continue;
        }
        let tail = &window[window.len().saturating_sub(margin)..];
        if let Some(newline) = tail.iter().rposition(|&b| b == b'\n') {
            if !tail[newline + 1..].contains(&b'\r') {
                let keep = window.len() - (tail.len() - newline - 1);
                result.extend_from_slice(&window[..keep]);
                pos += keep;
                continue;
            }
        }
        let mut line = window;
        let break_at = tail
            .iter()
            .rposition(|b| matches!(b, b' ' | b'\t' | b'.' | b',' | b'!' | b'?'));
        if let (true, Some(at)) = (line.len() > line_length - margin, break_at) {
            line = &line[..line.len() - (tail.len() - at - 1)];
        } else if line.last() == Some(&b'=')
            || (line.len() >= 2 && line[line.len() - 2] == b'=' && is_hex(line[line.len() - 1]))
            || ends_with_escape(line)
        {
            if line.last() == Some(&b'=') {
                line = &line[..line.len() - 1];
            } else if line.len() >= 2
                && line[line.len() - 2] == b'='
                && is_hex(line[line.len() - 1])
            {
                line = &line[..line.len() - 2];
            }
            let all_escapes = |l: &[u8]| {
                (3..=12).contains(&l.len())
                    && l.len().is_multiple_of(3)
                    && l.chunks(3)
                        .all(|c| c[0] == b'=' && is_hex(c[1]) && is_hex(c[2]))
            };
            while line.len() > 3
                && line.len() < len - pos
                && !all_escapes(line)
                && ends_with_escape(line)
            {
                let hex_digits = std::str::from_utf8(&line[line.len() - 2..]).unwrap_or("00");
                let code = u8::from_str_radix(hex_digits, 16).unwrap_or(0);
                if code < 128 {
                    break;
                }
                line = &line[..line.len() - 3];
                if code >= 0xc0 {
                    break;
                }
            }
        }
        if line.is_empty() {
            line = window;
        }
        if pos + line.len() < len && line.last() != Some(&b'\n') {
            if line.len() == line_length && ends_with_escape(line) {
                line = &line[..line.len() - 3];
            } else if line.len() == line_length {
                line = &line[..line.len() - 1];
            }
            pos += line.len();
            result.extend_from_slice(line);
            result.extend_from_slice(b"=\r\n");
        } else {
            pos += line.len();
            result.extend_from_slice(line);
        }
    }
    String::from_utf8_lossy(&result).into_owned()
}

// ----------------------------------------------------------------------------
// SMTP (DataStream, the client's name)
// ----------------------------------------------------------------------------

/// A message as an SMTP server reads it after `DATA` (nodemailer's `DataStream`):
/// each lone CR or LF made CRLF, a dot starting a line doubled, and the closing
/// `.` line.
pub fn smtp_data(message: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(message.len() + message.len() / 50 + 5);
    let mut previous: Option<u8> = None;
    for &byte in message {
        if previous == Some(b'\r') && byte != b'\n' {
            out.push(b'\n');
            if byte == b'.' {
                out.push(b'.');
            }
        } else if byte == b'\n' && previous != Some(b'\r') {
            out.push(b'\r');
        } else if byte == b'.' && matches!(previous, None | Some(b'\n')) {
            out.push(b'.');
        }
        out.push(byte);
        previous = Some(byte);
    }
    out.extend_from_slice(match previous {
        Some(b'\n') => b".\r\n".as_slice(),
        Some(b'\r') => b"\n.\r\n".as_slice(),
        _ => b"\r\n.\r\n".as_slice(),
    });
    out
}

/// The name nodemailer's SMTP client greets a server with when it is given none
/// (`SMTPConnection._getHostname`): the machine's host name when it is fully
/// qualified, else `[127.0.0.1]`; an IPv4 address in brackets.
pub fn smtp_client_name(hostname: &str) -> String {
    if !hostname.contains('.') {
        return "[127.0.0.1]".to_owned();
    }
    let dotted_quad = hostname.split('.').count() == 4
        && hostname
            .split('.')
            .all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()));
    if dotted_quad {
        format!("[{hostname}]")
    } else {
        hostname.to_owned()
    }
}

/// This machine's host name, as Node's `os.hostname()` reads it on Linux; empty
/// where there is none to read.
pub fn local_hostname() -> String {
    let read = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    read.trim().to_owned()
}
