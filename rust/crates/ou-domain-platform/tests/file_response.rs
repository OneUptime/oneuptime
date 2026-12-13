//! A file goes out as Node's `Response.sendFileResponse` sends it.

use axum::http::{HeaderMap, HeaderValue, StatusCode};
use http_body_util::BodyExt as _;
use ou_domain_platform::file_response::{
    attachment_response, content_disposition, parse_byte_range, safe_file_type, ByteRange,
};
use ou_domain_platform::state::StoredFile;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// `parseByteRangeHeader`: one range of the file; the whole file for no
/// header, several ranges or anything not understood; nothing for a range
/// past its end.
#[test]
fn a_range_header_is_read_as_node_reads_it() {
    let cases: &[(Option<&str>, usize, ByteRange)] = &[
        (None, 10, ByteRange::Ignore),
        (Some("  "), 10, ByteRange::Ignore),
        (Some("bytes=0-1,4-5"), 10, ByteRange::Ignore),
        (Some("items=0-1"), 10, ByteRange::Ignore),
        (Some("bytes=5"), 10, ByteRange::Ignore),
        (Some("bytes=a-1"), 10, ByteRange::Ignore),
        (Some("bytes=-"), 10, ByteRange::Ignore),
        (Some("bytes=0-1"), 0, ByteRange::Unsatisfiable),
        (Some("BYTES=-4"), 10, ByteRange::Valid { start: 6, end: 9 }),
        (Some("bytes=-40"), 10, ByteRange::Valid { start: 0, end: 9 }),
        (Some("bytes=-0"), 10, ByteRange::Unsatisfiable),
        (Some("bytes=10-"), 10, ByteRange::Unsatisfiable),
        (
            Some("bytes=99999999999999999999-"),
            10,
            ByteRange::Unsatisfiable,
        ),
        (Some("bytes=3-"), 10, ByteRange::Valid { start: 3, end: 9 }),
        (
            Some(" bytes=2-4 "),
            10,
            ByteRange::Valid { start: 2, end: 4 },
        ),
        (
            Some("bytes=2-400"),
            10,
            ByteRange::Valid { start: 2, end: 9 },
        ),
        (Some("bytes=4-2"), 10, ByteRange::Unsatisfiable),
        (Some("bytes=ab"), 10, ByteRange::Ignore),
        (Some("bytes\u{e9}0-1"), 10, ByteRange::Ignore),
    ];
    for (header, total, expected) in cases {
        assert_eq!(
            parse_byte_range(*header, *total),
            *expected,
            "{header:?} of {total}"
        );
    }
}

/// `getContentDisposition`: the name trimmed and cut at 100 UTF-16 units,
/// or "download"; ASCII with underscores, and whole, percent-encoded.
#[test]
fn a_file_name_is_written_as_node_writes_it() {
    assert_eq!(
        content_disposition("inline", "  "),
        "inline; filename=\"download\"; filename*=UTF-8''download"
    );
    assert_eq!(
        content_disposition("attachment", "r\u{e9}sum\u{e9} \u{1f600}.pdf"),
        "attachment; filename=\"r_sum____.pdf\"; filename*=UTF-8''r%C3%A9sum%C3%A9%20%F0%9F%98%80.pdf"
    );
    let long = "a".repeat(120);
    let cut = "a".repeat(100);
    assert_eq!(
        content_disposition("attachment", &long),
        format!("attachment; filename=\"{cut}\"; filename*=UTF-8''{cut}")
    );
    // A character that would cross the 100th unit is left out whole.
    let crossing = format!("{}\u{1f600}", "a".repeat(99));
    let kept = "a".repeat(99);
    assert_eq!(
        content_disposition("attachment", &crossing),
        format!("attachment; filename=\"{kept}\"; filename*=UTF-8''{kept}")
    );
}

/// `getSafeFileType`: only a type Node knows, in lower case.
#[test]
fn a_stored_type_goes_out_only_as_a_type_node_knows() {
    for (stored, sent) in [
        (" IMAGE/PNG ", "image/png"),
        ("video/mp4", "video/mp4"),
        ("application/pdf", "application/pdf"),
        ("text/html", "application/octet-stream"),
        ("", "application/octet-stream"),
    ] {
        assert_eq!(safe_file_type(stored), sent, "{stored}");
    }
}

/// An empty file has no range to give.
#[tokio::test]
async fn an_empty_file_is_sent_whole_or_refused_a_range() -> TestResult {
    let file = StoredFile {
        id: "file".to_string(),
        project_id: None,
        name: "empty.txt".to_string(),
        file_type: "text/plain".to_string(),
        bytes: Vec::new(),
    };
    let whole = attachment_response(&file, &HeaderMap::new());
    assert_eq!(whole.status(), StatusCode::OK);
    let mut ranged = HeaderMap::new();
    ranged.insert("range", HeaderValue::from_static("bytes=0-"));
    let refused = attachment_response(&file, &ranged);
    assert_eq!(refused.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(
        refused.headers().get("content-range"),
        Some(&HeaderValue::from_static("bytes */0"))
    );
    assert!(refused.into_body().collect().await?.to_bytes().is_empty());
    Ok(())
}
