//! What a model is given of a record's text: Node's `PromptText`, pinned with the vectors of
//! packages/Common/Tests/Utils/AI/PromptText.test.ts. Every embedded file becomes a short note
//! saying what it was, a long field is cut with a note saying how much is missing, and text with
//! neither comes back as it was.

use std::borrow::Cow;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ou_ai::llm::LLMMessage;
use ou_ai::prompt_text::{
    draft_field, field, find_note, fit_to_length, format_count, format_size, omit_data_urls,
    omit_embedded_data, omit_embedded_data_from_messages, omit_encoded_runs, PromptOmissions,
    MAX_DRAFT_PROMPT_FIELD_LENGTH, MAX_PROMPT_FIELD_LENGTH, MIN_ENCODED_RUN_LENGTH,
};
use ou_ai::{RedactionOptions, ToolResultSerializer};
use serde_json::json;

use crate::common::TestResult;

// Real 1x1 images, as Buffer.toString("base64") writes them.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
const JPEG_1X1: &str = "/9j/4AAQSkZJRgABAQEASABIAAD/2wBDAP//////////////////////////////////////////////////////////////////////////////////////wgALCAABAAEBAREA/8QAFBABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABPxA=";
const GIF: &str = "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
const WEBP: &str = "UklGRiQAAABXRUJQVlA4IBgAAAAwAQCdASoBAAEAAwA0JaQAA3AA/vuUAAA=";

/// `count` bytes of deterministic noise (xorshift), so base64 of them looks like a real file's.
fn noise(count: usize, seed: u64) -> Vec<u8> {
    let mut state = seed;
    (0..count)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

/// A screenshot of `kilobytes` KB: a JPEG's first bytes, then its "pixels".
fn jpeg_screenshot(kilobytes: usize) -> String {
    let mut bytes = noise(kilobytes * 1024, 7);
    bytes[..4].copy_from_slice(&[0xff, 0xd8, 0xff, 0xe0]);
    STANDARD.encode(bytes)
}

/// `count` bytes of noise as base64: an encoded file that is not an image.
fn noise_base64(count: usize) -> String {
    let mut bytes = noise(count, 11);
    // Not the first byte of any image the sniffer knows.
    bytes[0] = 0x01;
    STANDARD.encode(bytes)
}

fn png_screenshot(kilobytes: usize) -> String {
    let mut bytes = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    bytes.resize(kilobytes * 1024, 0x5a);
    STANDARD.encode(bytes)
}

fn omit(text: &str) -> String {
    omit_embedded_data(text).text.into_owned()
}

fn omissions_of(text: &str) -> PromptOmissions {
    omit_embedded_data(text).omissions
}

fn images(count: usize, bytes: usize) -> PromptOmissions {
    PromptOmissions {
        image_count: count,
        image_bytes: bytes,
        ..PromptOmissions::default()
    }
}

fn encoded(count: usize, bytes: usize) -> PromptOmissions {
    PromptOmissions {
        encoded_data_count: count,
        encoded_data_bytes: bytes,
        ..PromptOmissions::default()
    }
}

/// Text that comes back as it was: the same string, borrowed, with nothing left out.
fn assert_kept(text: &str) {
    let result = omit_embedded_data(text);
    assert!(
        matches!(result.text, Cow::Borrowed(kept) if kept == text),
        "{text:?}"
    );
    assert_eq!(result.omissions, PromptOmissions::default(), "{text:?}");
}

#[test]
fn a_screenshot_in_a_description_is_a_note_and_the_words_stay() -> TestResult {
    // The template the docs give.
    let description = [
        "Login check failed: Timeout 30000ms exceeded waiting for #login.",
        "",
        &format!(
            "![Login page](data:image/jpeg;base64,{})",
            jpeg_screenshot(340)
        ),
        "",
        "Retried from 3 probes.",
    ]
    .join("\n");
    assert_eq!(
        omit(&description),
        [
            "Login check failed: Timeout 30000ms exceeded waiting for #login.",
            "",
            "![Login page]([image omitted: JPEG, 340 KB])",
            "",
            "Retried from 3 probes.",
        ]
        .join("\n")
    );
    assert_eq!(omissions_of(&description), images(1, 340 * 1024));
    // The issue's own template: an image with no alt text.
    assert_eq!(
        omit(&format!(
            "![](data:image/jpeg;base64,{})",
            jpeg_screenshot(256)
        )),
        "![]([image omitted: JPEG, 256 KB])"
    );
    // Each image is named by what it is, and its bytes by its data.
    for (name, base64) in [
        ("PNG", PNG),
        ("JPEG", JPEG_1X1),
        ("GIF", GIF),
        ("WebP", WEBP),
    ] {
        let bytes = STANDARD.decode(base64)?.len();
        assert_eq!(
            omit(&format!("![x](data:image/png;base64,{base64})")),
            format!("![x]([image omitted: {name}, {}])", format_size(bytes))
        );
    }
    // By its bytes, not by what its URL claims.
    assert!(omit(&format!("data:image/png;base64,{JPEG_1X1}")).contains("[image omitted: JPEG,"));
    // An image of a type no browser shows inline is still an image.
    let svg = STANDARD.encode(r#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#);
    assert_eq!(
        omit(&format!("![logo](data:image/svg+xml;base64,{svg})")),
        "![logo]([image omitted: image/svg+xml, 46 bytes])"
    );
    assert_eq!(
        omissions_of(&format!("data:image/svg+xml;base64,{svg}")),
        images(1, 46)
    );
    Ok(())
}

#[test]
fn a_data_url_is_left_out_wherever_it_is_written() -> TestResult {
    let image = format!("data:image/png;base64,{PNG}");
    let note = "[image omitted: PNG, 70 bytes]";
    // HTML, CSS, JSON, autolinks and link definitions.
    assert_eq!(
        omit(&format!(r#"<img src="{image}" alt="Login">"#)),
        format!(r#"<img src="{note}" alt="Login">"#)
    );
    assert_eq!(
        omit(&format!("<img src='{image}'>")),
        format!("<img src='{note}'>")
    );
    assert_eq!(
        omit(&format!("background: url({image}) no-repeat;")),
        format!("background: url({note}) no-repeat;")
    );
    assert_eq!(
        omit(&json!({"screenshot": image}).to_string()),
        json!({"screenshot": note}).to_string()
    );
    assert_eq!(omit(&format!("<{image}>")), format!("<{note}>"));
    assert_eq!(
        omit(&format!("![Login][shot]\n\n[shot]: {image}")),
        format!("![Login][shot]\n\n[shot]: {note}")
    );
    // In prose, in a code span and in a code block.
    assert_eq!(
        omit(&format!("See {image} for the page.")),
        format!("See {note} for the page.")
    );
    assert_eq!(omit(&format!("`{image}`")), format!("`{note}`"));
    assert_eq!(
        omit(&format!("```\n{image}\n```")),
        format!("```\n{note}\n```")
    );
    // Any case, parameters, padding and back-to-back images.
    assert_eq!(omit(&format!("DATA:IMAGE/PNG;BASE64,{PNG}")), note);
    assert_eq!(
        omit(&format!("data:image/png;name=shot.png;base64,{PNG}")),
        note
    );
    assert_eq!(
        omit(&format!(
            "data:image/png;base64,{PNG}data:image/gif;base64,{GIF}"
        )),
        "[image omitted: PNG, 70 bytes][image omitted: GIF, 42 bytes]"
    );
    // The padding goes with the data, nothing after it does.
    assert_eq!(
        omit(&format!("data:image/png;base64,{PNG}==tail")),
        "[image omitted: PNG, 70 bytes]==tail"
    );
    // Text that runs into a data: URL keeps its words; a run of base64 that does is left out.
    assert_eq!(
        omit(&format!("xdata:image/png;base64,{PNG}")),
        "x[image omitted: PNG, 70 bytes]"
    );
    assert_eq!(
        omit(&format!(
            "{}data:image/png;base64,{PNG}",
            noise_base64(3000)
        )),
        "[encoded data omitted: 4 KB][image omitted: PNG, 70 bytes]"
    );
    Ok(())
}

#[test]
fn any_other_file_is_a_file_named_by_its_media_type() -> TestResult {
    let pdf = STANDARD.encode("%PDF-1.4 hello");
    assert_eq!(
        omit(&format!("[report](data:application/pdf;base64,{pdf})")),
        "[report]([file omitted: application/pdf, 14 bytes])"
    );
    assert_eq!(
        omit(&format!("data:;base64,{pdf}")),
        "[file omitted: 14 bytes]"
    );
    assert_eq!(
        omissions_of(&format!("data:application/pdf;base64,{pdf}")),
        encoded(1, 14)
    );
    // A media type too long or too odd to name is left unnamed.
    let long_type = format!("application/{}", "x".repeat(80));
    assert_eq!(
        omit(&format!("data:{long_type};base64,{PNG}")),
        "[image omitted: PNG, 70 bytes]"
    );
    assert_eq!(
        omit(&format!("data:{long_type};base64,QUJD")),
        "[file omitted: 3 bytes]"
    );
    for odd in ["png", "image/", ".a/b", "a/b%c", "a/b/c"] {
        let written = omit(&format!("data:{odd};base64,QUJD"));
        let what = if odd.starts_with("image/") {
            "image"
        } else {
            "file"
        };
        assert_eq!(written, format!("[{what} omitted: 3 bytes]"), "{odd}");
    }
    // Several are counted together.
    let text = [
        format!("![one](data:image/png;base64,{})", png_screenshot(10)),
        format!("![two](data:image/jpeg;base64,{})", jpeg_screenshot(20)),
        format!("[log](data:text/plain;base64,{})", STANDARD.encode("hello")),
    ]
    .join("\n");
    assert_eq!(
        omissions_of(&text),
        PromptOmissions {
            image_count: 2,
            image_bytes: 30 * 1024,
            encoded_data_count: 1,
            encoded_data_bytes: 5,
            ..PromptOmissions::default()
        }
    );
    Ok(())
}

#[test]
fn what_is_no_embedded_file_stays_as_it_was() -> TestResult {
    for text in [
        // A data: URL that is text.
        "data:,Hello%2C%20World",
        "data:text/plain,hello world",
        "data:image/svg+xml;utf8,<svg xmlns='x'></svg>",
        // A template before it is rendered.
        "![x](data:image/png;base64,{{syntheticResponses.0.screenshots.login}})",
        "metadata: 5 rows; data: none",
        // Base64 that is not after a comma.
        "data:image/png;base64 iVBORw0KGgo",
        // No ";base64" before the comma, or one cut short.
        "data:abc,QUJD",
        "data:image/png;base65,QUJD",
        ": a colon first",
        "",
        "Database connection pool exhausted on db-1 (max 100).",
        "# Heading\n\n- a list\n- **bold** and `code`\n\n| a | b |\n|---|---|",
        r#"{"error":"timeout","host":"10.0.0.1","took_ms":30001}"#,
        "Ünïcödé, 日本語, emoji 🚨🔥, RTL שלום",
        "line one\r\nline two\ttabbed",
    ] {
        assert_kept(text);
    }
    // A media type over 256 characters.
    assert_kept(&format!("data:{};base64,QUJD", "a".repeat(300)));
    assert_kept(&format!(
        "A sha256: {}, a JWT: eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig",
        "ab".repeat(32)
    ));
    assert_kept(&format!(
        "An SSH key: ssh-rsa {} user@host",
        "A".repeat(700)
    ));
    assert_kept(&"A".repeat(MIN_ENCODED_RUN_LENGTH - 1));
    // Base64url is not base64: a run with - and _ in it stays.
    assert_kept(&"ab-_".repeat(400));
    // Random text of every printable shape: a run of 1,024 base64 characters in a row is all but
    // impossible here.
    let alphabet: Vec<char> =
        "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789+/= .,;:!?()[]{}<>\"'`#*_-\n\t|~@$%^&"
            .chars()
            .collect();
    let picks = noise(200 * 3000, 42);
    for sample in 0..200 {
        let length = 1 + (sample * 37) % 3000;
        let text: String = picks[sample * 3000..sample * 3000 + length]
            .iter()
            .map(|&pick| alphabet[usize::from(pick) % alphabet.len()])
            .collect();
        assert_kept(&text);
    }
    Ok(())
}

#[test]
fn base64_with_no_data_url_around_it_is_left_out_when_it_is_encoded_bytes() -> TestResult {
    // A screenshot placed without its prefix is an image.
    let screenshot = png_screenshot(225);
    assert_eq!(
        omit(&format!("Screenshot: {screenshot}\nEnd.")),
        "Screenshot: [image omitted: PNG, 225 KB]\nEnd."
    );
    assert_eq!(omissions_of(&screenshot), images(1, 225 * 1024));
    // A long run that is not an image is encoded data, sized as text.
    let blob = noise_base64(3000);
    assert_eq!(
        omit(&format!(r#"{{"payload":"{blob}"}}"#)),
        r#"{"payload":"[encoded data omitted: 4 KB]"}"#
    );
    assert_eq!(omissions_of(&blob), encoded(1, blob.len()));
    // Base64 of a file holds upper- and lower-case letters and digits: these are text, however
    // long.
    for text in [
        "x".repeat(8000),
        "ACGTTGCA".repeat(500),
        "0123456789abcdef".repeat(256),
        "CHECKOUTFAILED".repeat(200),
        "0123456789".repeat(300),
    ] {
        assert_kept(&format!("({text})"));
    }
    // The run must be MIN_ENCODED_RUN_LENGTH characters long.
    let short = &blob[..MIN_ENCODED_RUN_LENGTH - 1];
    let long = &blob[..MIN_ENCODED_RUN_LENGTH];
    assert_kept(&format!("x {short} y"));
    assert_eq!(
        omit(&format!("x {long} y")),
        "x [encoded data omitted: 1 KB] y"
    );
    // Its padding goes with it: 1,000 bytes are 1,336 characters, the last two of them padding.
    let run = noise_base64(1000);
    assert!(run.ends_with("=="));
    assert_eq!(omit(&format!("({run})")), "([encoded data omitted: 1 KB])");
    Ok(())
}

#[test]
fn a_text_is_fit_to_its_length_at_a_word_and_never_through_a_note() -> TestResult {
    // A text that fits comes back as it is.
    let fits = "a".repeat(100);
    let fitted = fit_to_length(&fits, 100);
    assert!(matches!(fitted.text, Cow::Borrowed(kept) if kept == fits));
    assert_eq!(fitted.omitted_characters, 0);
    // A longer text ends at a word, with how much is missing.
    let text = format!("{}{}", "word ".repeat(30), "z".repeat(100));
    let fitted = fit_to_length(&text, 52);
    assert_eq!(
        fitted.text,
        format!(
            "{}… [{} more characters omitted]",
            "word ".repeat(10).trim_end(),
            format_count(text.len() - 49)
        )
    );
    assert_eq!(fitted.omitted_characters, text.len() - 49);
    // With no word end close by, it cuts where it must.
    assert_eq!(
        fit_to_length(&"x".repeat(500), 200).text,
        format!("{}… [300 more characters omitted]", "x".repeat(200))
    );
    // It never keeps half of a character.
    let split = format!("{}🚨{}", "a".repeat(9), "b".repeat(100));
    let fitted = fit_to_length(&split, 10);
    assert_eq!(
        fitted.text,
        format!("{}… [102 more characters omitted]", "a".repeat(9))
    );
    // It never keeps half of a note it wrote.
    let text = format!(
        "{}[image omitted: PNG, 340 KB]{}",
        "a".repeat(80),
        "b".repeat(200)
    );
    assert_eq!(
        fit_to_length(&text, 90).text,
        format!(
            "{}… [{} more characters omitted]",
            "a".repeat(80),
            format_count(text.len() - 80)
        )
    );
    // A bracket that is not a note can be cut like any text: at the word end before "below".
    let text = format!("{}[see below{}", "a".repeat(80), "b".repeat(200));
    assert!(fit_to_length(&text, 90)
        .text
        .starts_with(&format!("{}[see… [", "a".repeat(80))));
    // Nor is a note that closed before the cut, or one opened too far back to be one.
    let closed = format!(
        "{}[image omitted: PNG, 3 KB] {}",
        "a".repeat(10),
        "b".repeat(200)
    );
    assert_eq!(
        fit_to_length(&closed, 60).text,
        format!(
            "{}[image omitted: PNG, 3 KB]… [{} more characters omitted]",
            "a".repeat(10),
            format_count(closed.len() - 36)
        )
    );
    let far = format!("[image omitted: {}]", "y".repeat(150));
    assert_eq!(
        fit_to_length(&far, 140).text,
        format!("{}… [27 more characters omitted]", &far[..140])
    );
    // Counted as JavaScript counts a string: in UTF-16 code units.
    let faces = "😀".repeat(10);
    let fitted = fit_to_length(&faces, 5);
    assert_eq!(
        fitted.text,
        format!("{}… [16 more characters omitted]", "😀".repeat(2))
    );
    assert_eq!(fitted.omitted_characters, 16);
    // Nothing at all may be kept.
    assert_eq!(
        fit_to_length("abc", 0).text,
        "… [3 more characters omitted]"
    );
    Ok(())
}

#[test]
fn a_field_leaves_out_embedded_data_then_holds_to_its_length() -> TestResult {
    // Nothing is the empty string.
    assert_eq!(field(None, MAX_PROMPT_FIELD_LENGTH, None), "");
    assert_eq!(field(Some(""), MAX_PROMPT_FIELD_LENGTH, None), "");
    // A short field comes back as it is.
    assert_eq!(
        field(Some("Disk full on db-1"), MAX_PROMPT_FIELD_LENGTH, None),
        "Disk full on db-1"
    );
    // The limit applies after the screenshot is left out: 3 MB of base64 and 200 characters of
    // words, which all fit.
    let words = "The checkout page returned 502 for 4 minutes. ".repeat(4);
    let description = format!(
        "{words}\n\n![Checkout](data:image/png;base64,{})",
        png_screenshot(2300)
    );
    assert!(description.len() > 3_000_000);
    assert_eq!(
        field(Some(&description), MAX_PROMPT_FIELD_LENGTH, None),
        format!("{words}\n\n![Checkout]([image omitted: PNG, 2.2 MB])")
    );
    // A field is held to MAX_PROMPT_FIELD_LENGTH characters by default.
    let held = field(
        Some(&"log line\n".repeat(1000)),
        MAX_PROMPT_FIELD_LENGTH,
        None,
    );
    assert!(held.len() < MAX_PROMPT_FIELD_LENGTH + 60);
    assert!(held.ends_with(" more characters omitted]"), "{held}");
    // A draft takes more of a field.
    let draft = field(
        Some(&"detail ".repeat(3000)),
        MAX_DRAFT_PROMPT_FIELD_LENGTH,
        None,
    );
    assert!(draft.len() > MAX_DRAFT_PROMPT_FIELD_LENGTH - 64);
    assert!(draft.contains("more characters omitted]"));
    // What was left out adds up across fields.
    let mut omissions = PromptOmissions::default();
    for value in [
        format!("![a](data:image/png;base64,{PNG})"),
        format!("![b](data:image/gif;base64,{GIF})"),
        // 5,000 characters: cut after the 800th "word ", at the 4,000th.
        "word ".repeat(1000),
        "short".to_string(),
    ] {
        field(Some(&value), MAX_PROMPT_FIELD_LENGTH, Some(&mut omissions));
    }
    assert_eq!(
        omissions,
        PromptOmissions {
            image_count: 2,
            image_bytes: 70 + 42,
            encoded_data_count: 0,
            encoded_data_bytes: 0,
            shortened_text_count: 1,
            omitted_character_count: 1001,
        }
    );
    // A draft's field is held to MAX_DRAFT_PROMPT_FIELD_LENGTH and adds up what it left out.
    let mut omissions = PromptOmissions::default();
    let drafted = draft_field(Some(&"detail ".repeat(3000)), Some(&mut omissions));
    assert!(drafted.len() < MAX_DRAFT_PROMPT_FIELD_LENGTH + 64);
    assert_eq!(omissions.shortened_text_count, 1);
    assert_eq!(draft_field(None, None), "");
    Ok(())
}

#[test]
fn a_calls_messages_lose_their_embedded_data_and_only_those_are_copied() -> TestResult {
    // Messages with nothing embedded are the very same messages.
    let messages = vec![
        LLMMessage::system("You are an SRE."),
        LLMMessage::user("Why is checkout down?"),
    ];
    let result = omit_embedded_data_from_messages(&messages);
    assert!(matches!(&result.messages, Cow::Borrowed(same) if same.as_ptr() == messages.as_ptr()));
    assert_eq!(result.omissions, PromptOmissions::default());
    // Only the messages that held embedded data are copied; the caller's own are untouched.
    let system = LLMMessage::system("You are an SRE.");
    let tool = LLMMessage::tool(
        "call_1",
        format!("description=![x](data:image/png;base64,{PNG})"),
    );
    let messages = vec![system.clone(), tool.clone()];
    let result = omit_embedded_data_from_messages(&messages);
    assert!(matches!(result.messages, Cow::Owned(_)));
    assert_eq!(
        result.messages.as_ref(),
        [
            system,
            LLMMessage::tool("call_1", "description=![x]([image omitted: PNG, 70 bytes])"),
        ]
    );
    assert_eq!(messages[1], tool);
    assert_eq!(result.omissions, images(1, 70));
    Ok(())
}

#[test]
fn what_was_left_out_is_said_in_one_sentence_per_kind() -> TestResult {
    // Nothing left out says nothing.
    assert_eq!(PromptOmissions::default().describe(), None);
    assert!(!PromptOmissions::default().has_omissions());
    assert_eq!(
        images(1, 340 * 1024).describe().as_deref(),
        Some("Left out 1 embedded image (340 KB): AI reads text, not images.")
    );
    assert_eq!(
        PromptOmissions {
            image_count: 2,
            image_bytes: 2_621_440,
            encoded_data_count: 1,
            encoded_data_bytes: 4096,
            shortened_text_count: 3,
            omitted_character_count: 12345,
        }
        .describe()
        .as_deref(),
        Some(
            "Left out 2 embedded images (2.5 MB): AI reads text, not images. Left out 4 KB of encoded data: AI reads text only. Shortened 3 long texts: 12,345 characters left out."
        )
    );
    // Only the kinds left out are said.
    assert_eq!(
        encoded(1, 4096).describe().as_deref(),
        Some("Left out 4 KB of encoded data: AI reads text only.")
    );
    assert_eq!(
        PromptOmissions {
            shortened_text_count: 1,
            omitted_character_count: 5,
            ..PromptOmissions::default()
        }
        .describe()
        .as_deref(),
        Some("Shortened 1 long text: 5 characters left out.")
    );
    // It names no product, which an installation can rename.
    let every = PromptOmissions {
        image_count: 1,
        image_bytes: 1,
        encoded_data_count: 1,
        encoded_data_bytes: 1,
        shortened_text_count: 1,
        omitted_character_count: 1,
    };
    let sentence = every.describe().unwrap_or_default();
    assert!(sentence.contains("1 long text:"), "{sentence}");
    assert!(!sentence.to_lowercase().contains("oneuptime"), "{sentence}");
    // Kept in Node's shape.
    assert_eq!(
        serde_json::to_value(every)?,
        json!({
            "imageCount": 1, "imageBytes": 1, "encodedDataCount": 1, "encodedDataBytes": 1,
            "shortenedTextCount": 1, "omittedCharacterCount": 1
        })
    );
    Ok(())
}

#[test]
fn sizes_and_counts_are_written_as_node_writes_them() -> TestResult {
    for (bytes, size) in [
        (0, "0 bytes"),
        (1, "1 byte"),
        (1023, "1,023 bytes"),
        (1024, "1 KB"),
        (340 * 1024, "340 KB"),
        (1_048_575, "1,024 KB"),
        (1024 * 1024, "1 MB"),
        // 2.4 MiB, rounded to a byte as Node rounds it first.
        (2_516_582, "2.4 MB"),
        (12 * 1024 * 1024, "12 MB"),
    ] {
        assert_eq!(format_size(bytes), size, "{bytes}");
    }
    assert_eq!(format_count(0), "0");
    assert_eq!(format_count(999), "999");
    assert_eq!(format_count(1_234_567), "1,234,567");
    Ok(())
}

#[test]
fn megabytes_are_read_once() -> TestResult {
    // A 12 MB screenshot is left out.
    let description = format!(
        "Before.\n![x](data:image/png;base64,{})\nAfter.",
        png_screenshot(12 * 1024)
    );
    assert_eq!(
        omit(&description),
        "Before.\n![x]([image omitted: PNG, 12 MB])\nAfter."
    );
    // 16 MB of text with nothing embedded is kept, and a field of it is held to its length.
    let text = "GET /api/checkout 502 upstream timed out\n".repeat(400_000);
    assert_kept(&text);
    assert!(field(Some(&text), MAX_PROMPT_FIELD_LENGTH, None).len() < MAX_PROMPT_FIELD_LENGTH + 60);
    // A run of 16 MB of base64 with no prefix is one note.
    assert_eq!(
        omit(&noise_base64(12 * 1024 * 1024)),
        "[encoded data omitted: 16 MB]"
    );
    Ok(())
}

#[test]
fn data_urls_and_encoded_runs_are_left_out_apart_or_together() -> TestResult {
    let blob = noise_base64(3000);
    let text = format!("![x](data:image/png;base64,{PNG}) and {blob} end");
    let urls = omit_data_urls(&text);
    assert_eq!(
        urls.text,
        format!("![x]([image omitted: PNG, 70 bytes]) and {blob} end")
    );
    assert_eq!(urls.omissions, images(1, 70));
    let runs = omit_encoded_runs(&text);
    assert_eq!(
        runs.text,
        format!("![x](data:image/png;base64,{PNG}) and [encoded data omitted: 4 KB] end")
    );
    assert_eq!(runs.omissions, encoded(1, blob.len()));
    // One after the other, they leave out what omit_embedded_data does.
    assert_eq!(omit_encoded_runs(&urls.text).text, omit(&text));
    Ok(())
}

/// `#17237`: the data of a file ends at the colon of the `data:` right after it, whose four
/// letters were read as base64. The results are Node's, its odd ones too.
#[test]
fn files_back_to_back_are_a_note_each() -> TestResult {
    for (text, expected, omissions) in [
        (
            "data:text/plain;base64,AAAAdata:text/plain;base64,BBBB",
            "[file omitted: text/plain, 6 bytes][file omitted: text/plain, 3 bytes]",
            encoded(2, 9),
        ),
        (
            "GET /?q=data:a/b;base64,AAAAdata:a/b;base64,BBBB HTTP/1.1",
            "GET /?q=[file omitted: a/b, 6 bytes][file omitted: a/b, 3 bytes] HTTP/1.1",
            encoded(2, 9),
        ),
        (
            "data:text/plain;base64,AAAA data:text/plain;base64,BBBB",
            "[file omitted: text/plain, 3 bytes] [file omitted: text/plain, 3 bytes]",
            encoded(2, 6),
        ),
        (
            "data:text/plain;base64,AAAAdata:text/plain;base64,BBBBdata:text/plain;base64,CCCC",
            "[file omitted: text/plain, 6 bytes][file omitted: text/plain, 6 bytes][file omitted: text/plain, 3 bytes]",
            encoded(3, 15),
        ),
        (
            "data:text/plain;base64,AAA=data:text/plain;base64,BB==data:text/plain;base64,CCCC",
            "[file omitted: text/plain, 2 bytes][file omitted: text/plain, 1 byte][file omitted: text/plain, 3 bytes]",
            encoded(3, 6),
        ),
        (
            "x data:text/plain;base64,AAAADATA:text/plain;base64,BBBB y",
            "x [file omitted: text/plain, 6 bytes][file omitted: text/plain, 3 bytes] y",
            encoded(2, 9),
        ),
        (
            "data:data:text/plain;base64,AAAA",
            "data:[file omitted: text/plain, 3 bytes]",
            encoded(1, 3),
        ),
        (
            "data:text/plain;base64,data:text/plain;base64,AAAA",
            "[file omitted: text/plain, 3 bytes][file omitted: text/plain, 3 bytes]",
            encoded(2, 6),
        ),
        (
            "data:text/plain;base64,datadata:text/plain;base64,datadata:text/plain;base64,data",
            "[file omitted: text/plain, 6 bytes][file omitted: text/plain, 6 bytes][file omitted: text/plain, 3 bytes]",
            encoded(3, 15),
        ),
        // The second file cut off: before its data, in its media type, right after "data:".
        (
            "data:text/plain;base64,AAAAdata:text/plain;base64,",
            "[file omitted: text/plain, 6 bytes]:text/plain;base64,",
            encoded(1, 6),
        ),
        (
            "data:text/plain;base64,AAAAdata:text/pl",
            "[file omitted: text/plain, 6 bytes]:text/pl",
            encoded(1, 6),
        ),
        (
            "data:text/plain;base64,AAAAdata:",
            "[file omitted: text/plain, 6 bytes]:",
            encoded(1, 6),
        ),
    ] {
        assert_eq!(omit(text), expected, "{text}");
        assert_eq!(omissions_of(text), omissions, "{text}");
        assert_eq!(omit_data_urls(text).text, expected, "{text}");
    }

    // An image is one on either side.
    let image_and_file = PromptOmissions {
        encoded_data_count: 1,
        ..images(1, 70)
    };
    let image_last = format!("data:text/plain;base64,AAAAdata:image/png;base64,{PNG}");
    assert_eq!(
        omit(&image_last),
        "[file omitted: text/plain, 6 bytes][image omitted: PNG, 70 bytes]"
    );
    assert_eq!(
        omissions_of(&image_last),
        PromptOmissions {
            encoded_data_bytes: 6,
            ..image_and_file
        }
    );
    let image_first = format!("data:image/png;base64,{PNG}data:text/plain;base64,BBBB");
    assert_eq!(
        omit(&image_first),
        "[image omitted: PNG, 70 bytes][file omitted: text/plain, 3 bytes]"
    );
    assert_eq!(
        omissions_of(&image_first),
        PromptOmissions {
            encoded_data_bytes: 3,
            ..image_and_file
        }
    );

    // Megabytes of them, whose base64 needs no padding.
    let screenshot = format!("data:image/png;base64,{}", png_screenshot(3 * 1024));
    assert_eq!(
        omit(&format!("Before {screenshot}{screenshot} after")),
        "Before [image omitted: PNG, 3 MB][image omitted: PNG, 3 MB] after"
    );
    Ok(())
}

/// `#17237`: whatever a record or a log line holds, reading it for a model comes to its end.
#[test]
fn no_text_ends_its_own_reading() -> TestResult {
    let long_run = noise_base64(1500);
    let image = format!("data:image/png;base64,{PNG}");
    let pieces = [
        "data:text/plain;base64,AAAA",
        "DATA:a/b;base64,QUJD",
        "data:application/pdf;name=x%20y;base64,QUI=",
        "data:;base64,QQ==",
        &image,
        &long_run,
        PNG,
        "data:",
        "data",
        "dat",
        "Data:",
        "a/b",
        "image/png",
        ";base64",
        ";base64,",
        ",",
        ":",
        ";",
        "=",
        "==",
        "AAAA",
        "d",
        "0",
        "/+",
        " ",
        "\n",
        "{{screenshot}}",
        "[image omitted: PNG, 3 KB]",
        "[file omitted: ",
        "]",
        "password=",
        "é",
        "😀",
    ];
    for seed in 1..=4_000 {
        let text: String = noise(24, seed)
            .into_iter()
            .map(|pick| pieces[usize::from(pick) % pieces.len()])
            .collect();
        let without_data = omit(&text);
        // What is left holds nothing more to leave out.
        assert_eq!(omit(&without_data), without_data, "{text}");
        let _ = (omit_data_urls(&text), omit_encoded_runs(&text));
        let _ = field(Some(&text), 40, None);
        let _ = find_note(&text);
        let _ =
            ToolResultSerializer::redact_and_omit_embedded_data(&text, RedactionOptions::default());
    }
    Ok(())
}

#[test]
fn redaction_reads_the_text_between_the_data_urls_and_the_encoded_runs() -> TestResult {
    let omitted = |text: &str| {
        let redacted =
            ToolResultSerializer::redact_and_omit_embedded_data(text, RedactionOptions::default());
        (redacted.text, redacted.redaction_count)
    };
    // A data: URL is left out before the rules read the text: its data is a file's, never hex
    // digits to hide.
    let hex = format!("data:application/octet-stream;base64,{}", "ab".repeat(32));
    assert_eq!(
        omitted(&hex),
        (
            "[file omitted: application/octet-stream, 48 bytes]".to_string(),
            0
        )
    );
    let alone = ToolResultSerializer::redact(&hex);
    assert_eq!(
        (alone.text.as_str(), alone.redaction_count),
        ("data:application/octet-stream;base64,[redacted-hex]", 1)
    );
    // A run of base64 is left out after them: a secret written with one keeps its shape.
    let blob = noise_base64(3000);
    assert_eq!(
        omitted(&format!("password={blob}")),
        ("password=[redacted]".to_string(), 1)
    );
    assert_eq!(
        omitted(&format!("blob {blob} end")),
        ("blob [encoded data omitted: 4 KB] end".to_string(), 0)
    );
    Ok(())
}

#[test]
fn every_note_omit_embedded_data_writes_is_found() -> TestResult {
    for note in [
        "[image omitted: PNG, 340 KB]",
        "[image omitted: image/svg+xml, 3 KB]",
        "[image omitted: 12 bytes]",
        "[file omitted: application/pdf, 1.2 MB]",
        "[file omitted: 1 byte]",
        "[encoded data omitted: 16 MB]",
        "[encoded data omitted: 1,023 bytes]",
        "[image omitted: 12, 3 KB]",
    ] {
        assert_eq!(find_note(&format!("before {note} after")), Some(note));
    }
    let written = omit(&format!(
        "data:image/png;base64,{PNG} data:application/pdf;base64,QUJD {}",
        noise_base64(2000)
    ));
    assert_eq!(
        written,
        "[image omitted: PNG, 70 bytes] [file omitted: application/pdf, 3 bytes] [encoded data omitted: 3 KB]"
    );
    assert_eq!(find_note(&written), Some("[image omitted: PNG, 70 bytes]"));
    assert_eq!(
        find_note(&written[30..]),
        Some("[file omitted: application/pdf, 3 bytes]")
    );
    assert_eq!(
        find_note(&written[72..]),
        Some("[encoded data omitted: 3 KB]")
    );
    // An image's note is found before a file's, wherever each is.
    assert_eq!(
        find_note("[file omitted: 1 byte] [image omitted: 2 bytes]"),
        Some("[image omitted: 2 bytes]")
    );
    // What a note names is at most 64 code units, as JavaScript counts them.
    let named = |kind: &str| format!("[file omitted: {kind}, 3 KB]");
    let at_most = named(&"😀".repeat(32));
    assert_eq!(find_note(&at_most), Some(at_most.as_str()));
    assert_eq!(find_note(&named(&"😀".repeat(33))), None);
    assert_eq!(find_note(&named(&"k".repeat(65))), None);
    for text in [
        // Text that only talks about notes.
        "Images are [image omitted: …] in prompts.",
        // No size.
        "[image omitted: PNG]",
        // An unclosed note.
        "[image omitted: PNG, 340 KB",
        "[image omitted: PNG, 340 GB]",
        "[image omitted: PNG, 340KB]",
        "[image omitted, 3 KB]",
        "[video omitted: 3 KB]",
        "",
    ] {
        assert_eq!(find_note(text), None, "{text}");
    }
    // A note is no longer than the longest one written: 112 code units.
    let longest = format!("[file omitted: {}, 1,234,567 bytes]", "k".repeat(64));
    assert_eq!(find_note(&longest), Some(longest.as_str()));
    let longer = format!(
        "[file omitted: {}, {} bytes]",
        "k".repeat(64),
        "1,234".repeat(8)
    );
    assert_eq!(find_note(&longer), None);
    Ok(())
}
