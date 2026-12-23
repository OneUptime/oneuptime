//! A model reads text: a screenshot in a record's description is hundreds of kilobytes of base64
//! that would only be billed. Each file embedded in a text is replaced by a note saying what it
//! was - "[image omitted: PNG, 340 KB]" - and the rest is kept as it is (Node's
//! `PromptText.omitEmbeddedData` and `describeOmissions`).
//!
//! OneUptime AI leaves the same out of every call it makes, by the same rules
//! (`ou_ai::prompt_text`, in a crate built on this one). A step does it first, so that its input
//! is measured by what is sent and its run's log says what was left out.

use ou_markdown::{get_inline_image_type_of_base64, is_base64_byte, InlineImageMimeType};

/// A run of base64 at least this long is a file with no `data:` URL around it: text has no word
/// this long, and a hash, a token or a key is far shorter.
const MIN_ENCODED_RUN: usize = 1_024;
/// The most read between `data:` and the comma its data starts after.
const MAX_MEDIA_TYPE: usize = 256;
/// The longest media type a note names.
const MAX_NAMED_MEDIA_TYPE: usize = 64;

/// What was left out of the texts read so far.
#[derive(Debug, Default)]
pub(super) struct LeftOut {
    images: usize,
    image_bytes: usize,
    others: usize,
    other_bytes: usize,
}

/// A `data:` URL with base64 data, by where its parts are in the text.
struct DataUrl {
    /// In lower case, without its parameters.
    media_type: String,
    data_start: usize,
    data_end: usize,
}

impl LeftOut {
    /// `text` with a note in place of each file embedded in it: a `data:` URL with base64 data,
    /// or a long run of what can only be encoded bytes.
    pub(super) fn leave_out_files(&mut self, text: &str) -> String {
        let bytes = text.as_bytes();
        let mut kept = String::new();
        // What is kept or replaced so far, and where the run of base64 being read starts.
        let mut done = 0;
        let mut at = 0;
        while at < bytes.len() {
            let end = at + base64_length(&bytes[at..]);
            let url = DataUrl::with_colon_at(text, end);
            // The scheme is written in letters base64 has too: it ends the run it is in.
            let run_end = if url.is_some() {
                end.saturating_sub("data".len()).max(at)
            } else {
                end
            };
            // Where there is no run, `at` can be inside a character.
            let run = text.get(at..run_end).unwrap_or_default();
            let padded_end = run_end + padding(&bytes[run_end..]);
            if let Some(note) = self.note_of_run(run, &bytes[at..end], padded_end - at) {
                kept.push_str(&text[done..at]);
                kept.push_str(&note);
                done = padded_end;
            }
            if let Some(url) = url {
                kept.push_str(&text[done..run_end.max(done)]);
                kept.push_str(&self.note_of_url(&url, text));
                done = url.data_end + padding(&bytes[url.data_end..]);
                at = done;
            } else {
                at = done.max(end + 1);
            }
        }
        kept.push_str(&text[done..]);
        kept
    }

    /// What was left out, for the run's log; nothing when nothing was.
    pub(super) fn describe(&self) -> Option<String> {
        let mut said = Vec::new();
        if self.images > 0 {
            said.push(format!(
                "Left out {} embedded {} ({}): AI reads text, not images.",
                with_thousands(self.images),
                if self.images == 1 { "image" } else { "images" },
                size(self.image_bytes)
            ));
        }
        if self.others > 0 {
            said.push(format!(
                "Left out {} of encoded data: AI reads text only.",
                size(self.other_bytes)
            ));
        }
        (!said.is_empty()).then(|| said.join(" "))
    }

    /// The note for a run of base64, when it is long enough to be a file and holds what one does:
    /// an image's first bytes, or letters of both cases and digits. A line of one letter
    /// repeated and a hex dump are text, however long. `whole` is the run with what follows it
    /// in letters, and `padded` its length with its padding.
    fn note_of_run(&mut self, run: &str, whole: &[u8], padded: usize) -> Option<String> {
        if run.len() < MIN_ENCODED_RUN {
            return None;
        }
        if let Some(image) = get_inline_image_type_of_base64(run) {
            return Some(self.image(Some(image_name(image)), decoded_length(run.len())));
        }
        let holds = |kind: fn(&u8) -> bool| whole.iter().any(kind);
        if !holds(u8::is_ascii_uppercase)
            || !holds(u8::is_ascii_lowercase)
            || !holds(u8::is_ascii_digit)
        {
            return None;
        }
        Some(self.other("encoded data", None, padded))
    }

    fn note_of_url(&mut self, url: &DataUrl, text: &str) -> String {
        let bytes = decoded_length(url.data_end - url.data_start);
        let media_type = Some(url.media_type.as_str()).filter(|name| is_named_media_type(name));
        match get_inline_image_type_of_base64(&text[url.data_start..]) {
            // What an image's bytes say it is, whatever its URL does.
            Some(image) => self.image(Some(image_name(image)), bytes),
            None if url.media_type.starts_with("image/") => self.image(media_type, bytes),
            None => self.other("file", media_type, bytes),
        }
    }

    fn image(&mut self, name: Option<&str>, bytes: usize) -> String {
        self.images += 1;
        self.image_bytes += bytes;
        note("image", name, bytes)
    }

    fn other(&mut self, what: &str, name: Option<&str>, bytes: usize) -> String {
        self.others += 1;
        self.other_bytes += bytes;
        note(what, name, bytes)
    }
}

impl DataUrl {
    /// The one whose scheme ends with a colon at `colon`. None when it holds no base64:
    /// `data:,Hello` is text, and a template's `data:image/png;base64,{{screenshot}}` a template.
    fn with_colon_at(text: &str, colon: usize) -> Option<Self> {
        let bytes = text.as_bytes();
        let scheme = bytes.get(colon.checked_sub("data".len())?..=colon)?;
        if !scheme.eq_ignore_ascii_case(b"data:") {
            return None;
        }
        let head_end = bytes.len().min(colon + 1 + MAX_MEDIA_TYPE);
        let head = &bytes[colon + 1..head_end];
        let comma = head.iter().position(|byte| *byte == b',')?;
        let is_head = |byte: &u8| byte.is_ascii_alphanumeric() || b"%!#$&*+-.^_/;=".contains(byte);
        if !head[..comma].iter().all(is_head) {
            return None;
        }
        let head = text[colon + 1..colon + 1 + comma].to_ascii_lowercase();
        let head = head.strip_suffix(";base64")?;
        let data_start = colon + 1 + comma + 1;
        let data_end = data_start + base64_length(&bytes[data_start..]);
        (data_end > data_start).then(|| Self {
            media_type: head.split(';').next().unwrap_or_default().to_string(),
            data_start,
            data_end,
        })
    }
}

fn base64_length(bytes: &[u8]) -> usize {
    let is_base64 = |byte: &&u8| is_base64_byte(**byte);
    bytes.iter().take_while(is_base64).count()
}

/// The `=` a run of base64 ends with: at most two.
fn padding(bytes: &[u8]) -> usize {
    let is_padding = |byte: &&u8| **byte == b'=';
    bytes.iter().take(2).take_while(is_padding).count()
}

/// How many bytes `length` characters of base64 are.
fn decoded_length(length: usize) -> usize {
    length * 3 / 4
}

/// `type/subtype` as a `data:` URL writes it, short enough to name.
fn is_named_media_type(media_type: &str) -> bool {
    let is_name = |part: &str| {
        part.starts_with(|c: char| c.is_ascii_alphanumeric())
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".+_-".contains(&byte))
    };
    media_type.len() <= MAX_NAMED_MEDIA_TYPE
        && media_type
            .split_once('/')
            .is_some_and(|(kind, subtype)| is_name(kind) && is_name(subtype))
}

fn image_name(image: InlineImageMimeType) -> &'static str {
    match image {
        InlineImageMimeType::Png => "PNG",
        InlineImageMimeType::Jpeg => "JPEG",
        InlineImageMimeType::Gif => "GIF",
        InlineImageMimeType::Webp => "WebP",
    }
}

fn note(what: &str, name: Option<&str>, bytes: usize) -> String {
    let name = name.map(|name| format!("{name}, ")).unwrap_or_default();
    format!("[{what} omitted: {name}{}]", size(bytes))
}

/// A size people read: "512 bytes", "340 KB", "2.4 MB".
fn size(bytes: usize) -> String {
    match bytes {
        1 => "1 byte".to_string(),
        0..1_024 => format!("{} bytes", with_thousands(bytes)),
        1_024..1_048_576 => format!("{} KB", with_thousands((bytes + 512) / 1_024)),
        _ => format!("{} MB", (bytes as f64 / 104_857.6).round() / 10.0),
    }
}

/// 1234567 as "1,234,567".
fn with_thousands(value: usize) -> String {
    let digits = value.to_string();
    let mut written = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            written.push(',');
        }
        written.push(digit);
    }
    written
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    use super::*;

    /// A file of `size` bytes in base64, starting with `start`: letters of both cases and
    /// digits, as a file has.
    fn file(start: &[u8], size: usize) -> String {
        let mut bytes = start.to_vec();
        bytes.resize(size, 0xd3);
        STANDARD.encode(bytes)
    }

    fn read(text: &str) -> (String, Option<String>) {
        let mut left_out = LeftOut::default();
        let kept = left_out.leave_out_files(text);
        (kept, left_out.describe())
    }

    /// What Node's `PromptText` makes of the same texts.
    #[test]
    fn a_file_in_a_text_becomes_a_note_of_what_it_was() {
        let image = file(b"\x89PNG\r\n\x1a\n", 300 * 1_024);
        // 1,536 characters with the two `=` it ends with, which are counted: 2 KB, not 1.
        let archive = file(b"PK\x03\x04", 1_150);
        for (text, kept, said) in [
            (
                format!("Checkout failed.\n\n![Login](data:image/png;base64,{image}) é"),
                "Checkout failed.\n\n![Login]([image omitted: PNG, 300 KB]) é",
                "Left out 1 embedded image (300 KB): AI reads text, not images.",
            ),
            // Named by its bytes, else by what its URL says, when that is a name.
            (
                "a DATA:Image/BMP;charset=x;BASE64,Qk0= b data:image/x y;base64,Qk0= c".to_string(),
                "a [image omitted: image/bmp, 2 bytes] b data:image/x y;base64,Qk0= c",
                "Left out 1 embedded image (2 bytes): AI reads text, not images.",
            ),
            (
                "data:application/pdf;base64,JVBERi0=, data:;base64,QQ==".to_string(),
                "[file omitted: application/pdf, 5 bytes], [file omitted: 1 byte]",
                "Left out 6 bytes of encoded data: AI reads text only.",
            ),
            // With no `data:` URL around it.
            (
                format!("body: \"{image}\" {archive}!"),
                "body: \"[image omitted: PNG, 300 KB]\" [encoded data omitted: 2 KB]!",
                "Left out 1 embedded image (300 KB): AI reads text, not images. Left out 2 KB of encoded data: AI reads text only.",
            ),
            // Straight after each other: the second one's `data` reads as the first one's data.
            (
                "data:text/plain;base64,AAAAdata:text/plain;base64,BBBB".to_string(),
                "[file omitted: text/plain, 6 bytes][file omitted: text/plain, 3 bytes]",
                "Left out 9 bytes of encoded data: AI reads text only.",
            ),
            (
                format!("{archive}data:image/gif;base64,R0lGODlhAQABAAAA"),
                "[encoded data omitted: 2 KB][image omitted: GIF, 12 bytes]",
                "Left out 1 embedded image (12 bytes): AI reads text, not images. Left out 2 KB of encoded data: AI reads text only.",
            ),
        ] {
            assert_eq!(read(&text), (kept.to_string(), Some(said.to_string())));
        }
    }

    #[test]
    fn a_text_with_no_file_in_it_is_kept_as_it_is() {
        for text in [
            String::new(),
            "Checkout failed: data: 12, metadata:ok, data:,Hello".to_string(),
            "<img src=\"data:image/png;base64,{{local.variables.shot}}\">".to_string(),
            // A long token, a line of one letter, a hex dump.
            file(b"key", 600),
            "=".repeat(2_000),
            "A".repeat(5_000),
            "0123456789abcdef".repeat(500),
        ] {
            assert_eq!(read(&text), (text, None));
        }
    }

    #[test]
    fn sizes_are_written_for_people() {
        for (bytes, written) in [
            (0, "0 bytes"),
            (1, "1 byte"),
            (1_023, "1,023 bytes"),
            (1_536, "2 KB"),
            (1_048_575, "1,024 KB"),
            (1_048_576, "1 MB"),
            (2_516_582, "2.4 MB"),
        ] {
            assert_eq!(size(bytes), written);
        }
    }
}
