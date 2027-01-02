//! Quotes and lists within one another, deeper than people write them.

use ou_markdown::{
    convert_to_plain_text, first_lines, first_paragraphs, first_web_link, with_addresses_in_place,
};
use std::time::{Duration, Instant};

/// What reads a text with many levels and many lines goes through the levels for each line: past
/// so many of them there are none. Each of these took minutes.
#[test]
fn a_text_of_many_levels_and_lines_is_read_in_time_in_line_with_its_length() {
    let half = |piece: &str| piece.repeat((1 << 16) / piece.len());
    for (level, line) in [(">", "\\\n"), ("- ", "| - |\n")] {
        let text = format!("{}x\n{}\n[a]: https://e.com", half(level), half(line));
        let reads: [(&str, &dyn Fn()); 5] = [
            ("as plain text", &|| {
                assert!(convert_to_plain_text(&text).len() > 1 << 16);
            }),
            ("its first paragraphs", &|| {
                assert!(!first_paragraphs(&text, 2).is_empty());
            }),
            ("its first lines", &|| assert!(first_lines(&text).is_some())),
            ("its first link", &|| {
                assert_eq!(first_web_link(&text), None)
            }),
            ("with its addresses in place", &|| {
                assert!(with_addresses_in_place(&text).len() >= text.len());
            }),
        ];
        for (name, read) in reads {
            let started = Instant::now();
            read();
            let took = started.elapsed();
            assert!(took < Duration::from_secs(20), "{level:?} {name}: {took:?}");
        }
    }
}
