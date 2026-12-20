//! Parity tests ported from Node's `OverLongText.test.ts` (#7229, #7600) and
//! `OverLongTextLinkTexts.test.ts` (#8238, #8668) for both `Marked` and `Remark`.

use ou_markdown::{
    has_over_long_line, hold_back_over_long_lines, hold_back_over_long_lines_for,
    hold_back_over_long_runs, hold_back_over_long_text, is_continuation_line, may_hold_back,
    OverLongTextParser, OVER_LONG_GROUP_MIN_LENGTH, OVER_LONG_LINE_KEPT_LENGTH,
    OVER_LONG_LINE_LENGTH, OVER_LONG_RUN_LENGTH,
};

struct HeldLine {
    in_view: Vec<String>,
    held: Vec<String>,
}

fn put_back(value: &str, held: &[String]) -> String {
    let mut out = String::with_capacity(value.len());
    let mut pos = 0usize;
    while let Some(rel) = value[pos..].find('\u{E005}') {
        let open = pos + rel;
        out.push_str(&value[pos..open]);
        let after_open = open + '\u{E005}'.len_utf8();
        if let Some(end_rel) = value[after_open..].find('\u{E006}') {
            let idx_str = &value[after_open..after_open + end_rel];
            if let Ok(idx) = idx_str.parse::<usize>() {
                if let Some(piece) = held.get(idx) {
                    out.push_str(piece);
                }
            }
            pos = after_open + end_rel + '\u{E006}'.len_utf8();
        } else {
            out.push_str(&value[open..]);
            pos = value.len();
            break;
        }
    }
    out.push_str(&value[pos..]);
    out
}

fn split_tokens(held_text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = held_text[pos..].find('\u{E005}') {
        let open = pos + rel;
        parts.push(held_text[pos..open].to_owned());
        let after_open = open + '\u{E005}'.len_utf8();
        if let Some(end_rel) = held_text[after_open..].find('\u{E006}') {
            pos = after_open + end_rel + '\u{E006}'.len_utf8();
        } else {
            pos = held_text.len();
            break;
        }
    }
    parts.push(held_text[pos..].to_owned());
    parts
}

fn hold_back_for(text: &str, parser: OverLongTextParser) -> HeldLine {
    let mut held: Vec<String> = Vec::new();
    let held_text = hold_back_over_long_lines_for(
        text,
        |piece: &str| {
            let resolved = put_back(piece, &held);
            let id = held.len();
            held.push(resolved);
            format!("\u{E005}{id}\u{E006}")
        },
        parser,
    );
    assert_eq!(
        put_back(&held_text, &held),
        text,
        "lossless round-trip failed"
    );
    HeldLine {
        in_view: split_tokens(&held_text),
        held,
    }
}

fn repeat_to(unit: &str, length: usize) -> String {
    let count = length.div_ceil(unit.len());
    unit.repeat(count)[..length].to_owned()
}

fn cut_after_space(line: &str, position: usize) -> usize {
    match line[..position].rfind(' ') {
        Some(space) if space + 64 >= position => space + 1,
        _ => position,
    }
}

#[test]
fn limits_and_predicates_match_node() {
    assert_eq!(OVER_LONG_LINE_LENGTH, 65_536);
    assert_eq!(OVER_LONG_RUN_LENGTH, 65_536);
    assert_eq!(OVER_LONG_LINE_KEPT_LENGTH, 1_024);
    assert!(!may_hold_back(""));
    assert!(!may_hold_back(&"a".repeat(65_536)));
    assert!(may_hold_back(&"a".repeat(65_537)));
    assert!(!has_over_long_line(&"a".repeat(65_536)));
    assert!(!has_over_long_line(&format!(
        "{}\n{}",
        "a".repeat(65_536),
        "b".repeat(65_536)
    )));
    assert!(has_over_long_line(&format!("x\n{}\ny", "a".repeat(65_537))));
}

#[test]
fn link_and_definition_across_start_cut_keep_delimiters_in_view_7229() {
    let title = "Checkout failed. ".repeat(4000);
    let address = format!("https://example.com/{}", "a".repeat(2000));
    let words = repeat_to("lorem ipsum ", 70_000).trim().to_owned();

    let cases = [
        (format!("[Run]({address} \"{title}\")"), " ", " \"", "\")"),
        (
            format!("![Shot]({address}.png \"{title}\")"),
            " ",
            " \"",
            "\")",
        ),
        (format!("[s]: {address} \"{title}\""), " ", " \"", "\""),
        (format!("> [s]: {address} \"{title}\""), " ", " \"", "\""),
        (format!("- [s]: {address} \"{title}\""), " ", " \"", "\""),
        (
            format!("[Run](<{address}> \"{title}\")"),
            ">",
            "> \"",
            "\")",
        ),
        (format!("[Run]({address} '{title}')"), " ", " '", "')"),
        (format!("[Run]({address} ({title}))"), " ", " (", "))"),
        (
            format!("[Run]({address}\t\"{title}\")"),
            "\t",
            "\t\"",
            "\")",
        ),
    ];
    for (line, addr_end, between, end) in &cases {
        let held = hold_back_for(line, OverLongTextParser::Marked);
        let addr_end_idx = line[OVER_LONG_LINE_KEPT_LENGTH..]
            .find(addr_end)
            .map_or(0, |r| OVER_LONG_LINE_KEPT_LENGTH + r);
        let kept_end = &held.in_view[2];
        assert_eq!(held.in_view[0], line[..OVER_LONG_LINE_KEPT_LENGTH]);
        assert_eq!(held.in_view[1], *between);
        assert_eq!(held.held[0], line[OVER_LONG_LINE_KEPT_LENGTH..addr_end_idx]);
        assert_eq!(
            held.held[1],
            line[addr_end_idx + between.len()..line.len() - kept_end.len()]
        );
        assert!(kept_end.ends_with(end));
        assert!(kept_end.starts_with("failed"));
    }

    // Link ending inside middle keeps "), " in view; title ending keeps '") ' in view.
    let ending_title = format!("[Run]({address} \"Checkout failed\") and then {words}");
    let h_title = hold_back_for(&ending_title, OverLongTextParser::Marked);
    assert_eq!(
        &h_title.in_view[..3],
        &[
            ending_title[..OVER_LONG_LINE_KEPT_LENGTH].to_owned(),
            " \"".to_owned(),
            "\") ".to_owned()
        ]
    );
    assert_eq!(h_title.held[1], "Checkout failed");
    assert_eq!(h_title.held.len(), 3);

    let ending_link = format!("[Run]({address}), then {words}");
    let h_link = hold_back_for(&ending_link, OverLongTextParser::Marked);
    assert_eq!(h_link.in_view[1], "), ");

    // Bare address and autolink across start cut
    let bare = format!("See {address}. Then {words}");
    let h_bare = hold_back_for(&bare, OverLongTextParser::Marked);
    assert_eq!(h_bare.in_view[1], ". ");
    let auto = format!("See <{address}> and {words}");
    let h_auto = hold_back_for(&auto, OverLongTextParser::Marked);
    assert_eq!(h_auto.in_view[1], "> ");

    // Whitespace longer than 64 chars keeps 64 in view and holds rest.
    let long_ws = format!("[Run]({address}{}\"{title}\")", " ".repeat(100));
    let h_ws = hold_back_for(&long_ws, OverLongTextParser::Marked);
    assert_eq!(h_ws.in_view[1], " ".repeat(64));
    assert!(h_ws.held[1].starts_with(&format!("{}\"Checkout", " ".repeat(36))));

    // `](` split at start cut keeps `(` in view.
    let split_close = format!(
        "{}[Run]({address} \"{title}\")",
        "x".repeat(OVER_LONG_LINE_KEPT_LENGTH - 5)
    );
    let h_sc = hold_back_for(&split_close, OverLongTextParser::Marked);
    assert!(h_sc.in_view[0].ends_with("[Run]("));
    assert_eq!(h_sc.held[0], address);
    assert_eq!(h_sc.in_view[1], " \"");

    // Emoji escaped by trailing backslash at start cut stays whole.
    let emoji = "😀";
    let start_prefix = "[Run](https://example.com/";
    let emoji_line = format!(
        "{start_prefix}{}\\{emoji}{} \"{title}\")",
        "b".repeat(OVER_LONG_LINE_KEPT_LENGTH - start_prefix.len() - 1),
        "b".repeat(2000)
    );
    let h_em = hold_back_for(&emoji_line, OverLongTextParser::Marked);
    assert!(h_em.in_view[0].ends_with(&format!("b\\{emoji}")));
    assert_eq!(h_em.held[0], "b".repeat(2000));
}

#[test]
fn link_and_bare_address_across_end_cut_keep_openings_7229_7600() {
    let address = format!("https://example.com/{}", "a".repeat(2000));
    let words = repeat_to("lorem ipsum ", 70_000).trim().to_owned();
    let filler = "log line text ".repeat(5000);

    for (link, opening) in [
        (format!("[Run]({address}) now"), "[Run]("),
        (format!("[Run]({address} \"Checkout failed\")"), "[Run]("),
        (format!("![Shot]({address}.png) now"), "![Shot]("),
        (format!("[Run](<{address}> \"t\")"), "[Run](<"),
        (format!("[**Run 42**]({address}) now"), "[**Run 42**]("),
        (format!("[a [b] c]({address}) now"), "[a [b] c]("),
        (format!("<{address}> now"), "<https:"),
    ] {
        let line = format!("{words} see {link}");
        let held = hold_back_for(&line, OverLongTextParser::Marked);
        assert_eq!(held.in_view[1], opening, "{link:.40}");
        assert_eq!(held.held.len(), 2);
    }

    // Link text over 1 KB across end cut keeps "[" and "](" in view.
    let long_text = "run ".repeat(300);
    let text_line = format!("{words} see [{long_text}]({address}) now");
    let h_text = hold_back_for(&text_line, OverLongTextParser::Marked);
    assert_eq!(&h_text.in_view[1..3], &["[".to_owned(), "](".to_owned()]);
    assert_eq!(h_text.held[1], long_text);

    // Bare URLs across end cut
    for (start, expected_view) in [
        ("https://example.com/", " https://example.com/"),
        ("http://example.com/", " http://example.com/"),
        ("ftp://example.com/", " ftp://example.com/"),
        ("www.example.com/", " www.example.com/"),
        ("HTTPS://Example.COM/", " HTTPS://Example.COM/"),
    ] {
        let line = format!("{filler}see {start}{} now", "a".repeat(2000));
        let held = hold_back_for(&line, OverLongTextParser::Marked);
        assert_eq!(held.in_view[1], expected_view, "{start}");
        assert_eq!(held.held.len(), 2);
    }

    // Bare address inside a word keeps scheme in view, prefix stays held.
    let inside_word = format!("{filler}see xhttps://example.com/{} now", "a".repeat(2000));
    let h_iw = hold_back_for(&inside_word, OverLongTextParser::Marked);
    assert_eq!(h_iw.in_view[1], "https://example.com/");
    assert!(h_iw.held[0].ends_with("see x"));
}

#[test]
fn marked_vs_remark_nested_brackets_code_spans_refs_and_unmatched_brackets_8238_8668() {
    let filler = "log line text ".repeat(5000);
    let runs = "run ".repeat(400);

    // Nested 1 deep: BOTH Marked and Remark keep `[` in view and extend past nested `]`.
    let nested1 = format!("{filler}see [run [42 {runs}run] x](/runs/42) now");
    let nested1_close = nested1.find("run] x").map_or(0, |p| p + 4);
    for parser in [OverLongTextParser::Marked, OverLongTextParser::Remark] {
        let held = hold_back_for(&nested1, parser);
        assert_eq!(held.in_view[1], "[");
        assert_eq!(held.in_view[2], &nested1[nested1_close..]);
    }

    // Nested 2 deep: Marked reads NO link (1 held piece); Remark keeps `[` and runs past both `]`.
    let nested2 = format!("{filler}see [run [a [42 {runs}run] b] x](/runs/42) now");
    let nested2_close = nested2.find("run] b]").map_or(0, |p| p + 7);
    assert_eq!(
        hold_back_for(&nested2, OverLongTextParser::Marked)
            .held
            .len(),
        1
    );
    let h_remark = hold_back_for(&nested2, OverLongTextParser::Remark);
    assert_eq!(h_remark.in_view[1], "[");
    assert_eq!(h_remark.in_view[2], &nested2[nested2_close..]);

    // Code spans of 1, 2, and 3 backticks across start & end cuts for both parsers.
    for ticks in ["`", "``", "```"] {
        let at_end = format!("{filler}see [run {ticks}code {runs}code{ticks} x](/runs/42) now");
        let at_start = format!("[run {ticks}code {runs}code{ticks} x](/runs/42) {filler}");
        for parser in [OverLongTextParser::Marked, OverLongTextParser::Remark] {
            let h_end = hold_back_for(&at_end, parser);
            assert_eq!(h_end.in_view[2], " x](/runs/42) now", "{ticks} {parser:?}");
            let h_start = hold_back_for(&at_start, parser);
            assert_eq!(h_start.in_view[0], "[run ", "{ticks} {parser:?}");
        }
    }

    // Full, collapsed, and shortcut references across start & end cuts.
    let label = format!("run 42 {}", "of the nightly build ".repeat(12));
    let end_pad = format!(" {}now", "z ".repeat(400));
    let shortcut_end = format!("{filler}see [{label}]{end_pad}\n\n[{label}]: /runs/42");
    let open = shortcut_end.find(&format!("[{label}]")).unwrap_or(0);
    for parser in [OverLongTextParser::Marked, OverLongTextParser::Remark] {
        let held = hold_back_for(&shortcut_end, parser);
        assert_eq!(
            held.in_view.last().map(String::as_str),
            Some(&shortcut_end[open..]),
            "{parser:?}"
        );
    }

    let collapsed_start = format!("{}[{label}][] {filler}", "x ".repeat(400));
    let collapsed_end = collapsed_start.find("][]").map_or(0, |p| p + 3);
    for parser in [OverLongTextParser::Marked, OverLongTextParser::Remark] {
        let held = hold_back_for(&collapsed_start, parser);
        assert_eq!(
            held.in_view[0],
            &collapsed_start[..collapsed_end],
            "{parser:?}"
        );
    }

    // #8668: unmatched `]` in middle closes kept start's `[` and stays in view;
    // unmatched `[` in middle paired with kept end's `]` stays in view.
    let close_in_middle = format!(
        "see [a {}] {filler} {}](/x) now",
        "b".repeat(1100),
        "x ".repeat(100)
    );
    let closer = close_in_middle.find(']').unwrap_or(0);
    for parser in [OverLongTextParser::Marked, OverLongTextParser::Remark] {
        let held = hold_back_for(&close_in_middle, parser);
        assert_eq!(
            held.in_view[0],
            &close_in_middle[..OVER_LONG_LINE_KEPT_LENGTH]
        );
        assert_eq!(held.in_view[1], "]");
        assert_eq!(
            held.held[0],
            &close_in_middle[OVER_LONG_LINE_KEPT_LENGTH..closer]
        );
    }

    let open_in_middle = format!(
        "see [a {}{filler}[c {}] then](/x) now",
        "x ".repeat(600),
        "y ".repeat(600)
    );
    for parser in [OverLongTextParser::Marked, OverLongTextParser::Remark] {
        let held = hold_back_for(&open_in_middle, parser);
        assert_eq!(held.in_view.len(), 3);
        assert_eq!(held.in_view[1], "[");
        assert!(held.held[1].starts_with("c y y"));
    }

    // Code span outside any link across start/end cuts is held back whole.
    let outside_code_start = format!("see ``code {runs}code`` and `x` {filler}");
    for parser in [OverLongTextParser::Marked, OverLongTextParser::Remark] {
        assert_eq!(
            hold_back_for(&outside_code_start, parser).in_view[0],
            "see "
        );
    }

    // Escape right at end cut stays whole in view.
    let escape_end = format!(
        "{filler}see {}\\*{}",
        "a".repeat(600),
        "b".repeat(OVER_LONG_LINE_KEPT_LENGTH - 1)
    );
    let bs = escape_end.rfind('\\').unwrap_or(0);
    for parser in [OverLongTextParser::Marked, OverLongTextParser::Remark] {
        assert_eq!(
            hold_back_for(&escape_end, parser).in_view[1],
            &escape_end[bs..]
        );
    }
}

#[test]
fn continuation_lines_and_over_long_runs_match_node() {
    for line in [
        "plain text",
        "  indented text",
        "\tindented with a tab",
        "    \"id\": 1,",
        "10 kittens",
        "a - b + c * d _ e = f ~ g # h [i] ! j",
        "plain text\r",
    ] {
        assert!(is_continuation_line(line), "should continue: {line:?}");
    }
    for line in [
        "",
        "   ",
        "# Title",
        "> quoted",
        "- item",
        "+ item",
        "* item",
        "___",
        "===",
        "1. item",
        "12) item",
        "```json",
        "~~~",
        "| a | b |",
        "a | b",
        "<div>",
        "the end -->",
        "[label]: https://example.com",
        "see ![shot](https://example.com/a.png)",
        "run `make` first",
        "line  ",
        "line\\",
    ] {
        assert!(!is_continuation_line(line), "must not continue: {line:?}");
    }

    let log_line = "2026-10-08T10:00:00Z INFO request served in 12 ms for web-01";
    let quoted = vec![format!("> {log_line}"); 1200];
    let nested = vec![format!("> > {log_line}"); 1200];
    let mut all_lines = Vec::with_capacity(2401);
    all_lines.extend(quoted);
    all_lines.extend(nested);
    all_lines.push(log_line.to_owned());
    let text = all_lines.join("\n");

    let mut held = Vec::new();
    let out = hold_back_over_long_runs(&text, |s| {
        let id = held.len();
        held.push(s.to_owned());
        format!("\u{E005}{id}\u{E006}")
    });
    assert_eq!(
        out.split('\n').collect::<Vec<_>>(),
        vec!["> \u{E005}0\u{E006}", "> > \u{E005}1\u{E006}", log_line]
    );
    assert_eq!(held.len(), 2);
    assert_eq!(held[0], vec![log_line; 1200].join("\n"));
    assert_eq!(held[1], held[0]);

    // Group shorter than OVER_LONG_GROUP_MIN_LENGTH stays, longer is held back.
    let rows = vec!["| web-01 | down |"; 4000].join("\n");
    let short_group = "a **short** line between rows";
    let long_count = OVER_LONG_GROUP_MIN_LENGTH.div_ceil(log_line.len());
    let long_group = vec![log_line; long_count].join("\n");
    let mixed = [
        rows.as_str(),
        short_group,
        rows.as_str(),
        long_group.as_str(),
        rows.as_str(),
    ]
    .join("\n");
    let mut held_mixed = Vec::new();
    let out_mixed = hold_back_over_long_runs(&mixed, |s| {
        let id = held_mixed.len();
        held_mixed.push(s.to_owned());
        format!("\u{E005}{id}\u{E006}")
    });
    assert_eq!(
        out_mixed,
        [
            rows.as_str(),
            short_group,
            rows.as_str(),
            "\u{E005}0\u{E006}",
            rows.as_str()
        ]
        .join("\n")
    );
    assert_eq!(held_mixed, vec![long_group]);

    // hold_back_over_long_text holds line middle first, then whole run.
    let long_line = repeat_to("lorem ipsum ", 100_000);
    let plain_lines = vec![log_line; 1500].join("\n");
    let combo = format!("{plain_lines}\n{long_line}\n{plain_lines}");
    let mut combo_held = Vec::new();
    let combo_out = hold_back_over_long_text(&combo, |s| {
        let resolved = put_back(s, &combo_held);
        let id = combo_held.len();
        combo_held.push(resolved);
        format!("\u{E005}{id}\u{E006}")
    });
    assert_eq!(
        combo_out,
        format!("\u{E005}{}\u{E006}", combo_held.len() - 1)
    );
    assert_eq!(put_back(&combo_out, &combo_held), combo);

    // Confirm cut_after_space agrees on 500-char address row (#7229)
    let title = "Checkout failed. ".repeat(4000);
    let row = format!("[Run](https://example.com/{} \"{title}\")", "a".repeat(500));
    let mut r_held = Vec::new();
    let r_out = hold_back_over_long_lines(&row, |s| {
        let id = r_held.len();
        r_held.push(s.to_owned());
        format!("\u{E005}{id}\u{E006}")
    });
    let ms = cut_after_space(&row, OVER_LONG_LINE_KEPT_LENGTH);
    let me = cut_after_space(&row, row.len() - OVER_LONG_LINE_KEPT_LENGTH);
    assert_eq!(
        r_out,
        format!("{}\u{E005}0\u{E006}{}", &row[..ms], &row[me..])
    );
    assert_eq!(r_held, vec![row[ms..me].to_owned()]);
}
