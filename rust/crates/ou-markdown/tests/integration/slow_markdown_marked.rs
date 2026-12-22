//! Parity tests ported from Node's `SlowMarkdownAsMarked.test.ts` (#7228,
//! #7599), `SlowMarkdownListItems.test.ts` (#7598), and
//! `OrdinaryEmailMarkdown.ts`.

use ou_markdown::{
    get_inline_character_count, get_marked_definition_address_start, get_marked_line_work,
    get_marked_link_end, get_word_punctuation_work, hold_back_slow_markdown,
    measure_slow_markdown_runs, render_email_markdown, MarkedLineWork, SlowMarkdownLimits,
    EMAIL_SLOW_MARKDOWN_LIMITS, MARKED_LIST_LINE_SHARE, MARKED_MASKED_ITEM_SHARE,
    MARKED_TAIL_READING_SHARE, MAX_MARKED_LABEL_LENGTH, SLACK_SLOW_MARKDOWN_LIMITS,
    SLOW_MARKDOWN_MAX_INLINE_WORK, VIEWER_SLOW_MARKDOWN_LIMITS,
};

const ONE_PIXEL_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
const BADGE: &str = "[![b](https://e.com/b.svg)](https://e.com)";
const LINE_SEPARATOR: char = '\u{2028}';

fn filler() -> String {
    format!("{}\n\n", "lorem ipsum dolor sit amet ".repeat(100).trim())
}

fn line_work(text: &str) -> MarkedLineWork {
    get_marked_line_work(text, 0, text.len(), false, false)
}

fn marked_work(text: &str) -> usize {
    measure_slow_markdown_runs(text, EMAIL_SLOW_MARKDOWN_LIMITS)
        .into_iter()
        .map(|r| r.inline_work)
        .sum()
}

fn run_work(text: &str) -> Vec<usize> {
    measure_slow_markdown_runs(text, EMAIL_SLOW_MARKDOWN_LIMITS)
        .into_iter()
        .map(|r| r.inline_work)
        .collect()
}

fn held_back(text: &str, limits: SlowMarkdownLimits) -> Vec<String> {
    let mut held = Vec::new();
    let held_cell = std::cell::RefCell::new(&mut held);
    hold_back_slow_markdown(
        text,
        limits,
        |s| {
            let mut h = held_cell.borrow_mut();
            h.push(s.to_owned());
            format!("\u{E005}{}\u{E006}", h.len() - 1)
        },
        |s| {
            let mut h = held_cell.borrow_mut();
            h.push(s.to_owned());
            format!("\u{E005}{}\u{E006}", h.len() - 1)
        },
    );
    held
}

fn references(count: usize, joiner: &str) -> String {
    let lines: Vec<String> = (0..count)
        .map(|i| {
            if i % 2 == 0 {
                format!("![Shot {i}][s]")
            } else {
                format!("[Run {i}][s]")
            }
        })
        .collect();
    format!("{}\n\n[s]: https://example.com/a.png", lines.join(joiner))
}

fn run_screenshots(count: usize) -> String {
    let mut shots = Vec::with_capacity(count);
    let mut defs = Vec::with_capacity(count);
    for i in 0..count {
        shots.push(format!("![Run {i}][s{i}]"));
        defs.push(format!(
            "[s{i}]: https://ci.example.com/runs/{i}/screenshot.png"
        ));
    }
    format!("{}\n\n{}", shots.join("\n"), defs.join("\n"))
}

fn query_address(length: usize) -> String {
    let mut address = String::from("https://grafana.example.com/d/abc/checkout?");
    let mut idx = 0usize;
    while address.len() < length {
        if idx > 0 {
            address.push('&');
        }
        address.push_str(&format!("k{idx}=v{idx}"));
        idx += 1;
    }
    address
}

fn repeat_lines(count: usize, line: &str) -> String {
    format!("{line}\n").repeat(count)
}

fn code_lines(count: usize, indent: &str) -> String {
    repeat_lines(count, &format!("{indent}const value = compute(input, 42);"))
}

#[test]
fn marked_line_work_closed_labels_and_unclosed_shapes() {
    for (text, masked_items) in [
        ("[Run](https://example.com/run)", 1),
        ("![Shot](https://example.com/a.png)", 1),
        ("[Run](https://example.com/run \"Run it\")", 1),
        ("[Run](<https://example.com/a b>)", 1),
        ("[Run][s]", 1),
        ("![Shot][s]", 1),
        ("[s][]", 1),
        ("[s]", 1),
        ("[](https://example.com)", 1),
        ("[a\\]b](https://example.com)", 2),
    ] {
        let lw = line_work(text);
        assert_eq!(lw.characters, 0, "{text}");
        assert_eq!(lw.masked_items, masked_items, "{text}");
        assert!(get_inline_character_count(text, false, false) > 1);
    }

    assert_eq!(line_work("[a][b][c][d]").masked_items, 2);
    assert_eq!(line_work("[a][b] [c][d] [e]").masked_items, 3);
    assert_eq!(line_work("[a](b)[c]").masked_items, 2);
    assert_eq!(line_work("[a](b)[c](d)").masked_items, 2);

    let longest = format!("[{}]", "a".repeat(MAX_MARKED_LABEL_LENGTH));
    let longer = format!("[{}]", "a".repeat(MAX_MARKED_LABEL_LENGTH + 1));
    assert_eq!(line_work(&longest).characters, 0);
    assert_eq!(line_work(&longest).masked_items, 1);
    assert_eq!(line_work(&longer).characters, 1);
    assert_eq!(line_work(&longer).masked_items, 0);

    let emph_label = line_work("[*Run* now][s]");
    assert_eq!(emph_label.characters, 2);
    assert_eq!(emph_label.masked_items, 1);

    for (text, characters, masked_items) in [
        ("[a", 1, 0),
        ("[a [b] c", 1, 1),
        ("[a `b]", 2, 0),
        ("[a](b", 1, 0),
        ("[a](b c)", 1, 0),
        ("[a](b \"c)", 1, 0),
        ("[a](<b)", 2, 0),
        ("[a](b(c)", 1, 0),
        ("[a]( b)", 1, 0),
        ("[a]([a]([a](", 3, 0),
    ] {
        let lw = line_work(text);
        assert_eq!(
            (lw.characters, lw.masked_items),
            (characters, masked_items),
            "{text}"
        );
    }
}

#[test]
fn marked_tail_reading_share_bounds_unclosed_link_tails() {
    assert_eq!(MARKED_TAIL_READING_SHARE, 8);
    let many = line_work(&format!("{} [b](c)", "[a](".repeat(100)));
    assert_eq!((many.characters, many.masked_items), (101, 0));
    let three = line_work(&format!("{} [b](c)", "[a](".repeat(3)));
    assert_eq!((three.characters, three.masked_items), (3, 1));
    let closed_8000 = line_work(&"[a](b) ".repeat(8_000));
    assert_eq!(
        (closed_8000.characters, closed_8000.masked_items),
        (0, 8_000)
    );
}

#[test]
fn marked_definitions_angles_at_runs_and_glued_badges_7599() {
    let query_link = format!(
        "[a]({}&q=*x*&r=_y_&s=a!b!c \"Run *now*, `twice`\")",
        query_address(512)
    );
    let tail_len = query_link.len() - "[a]".len();
    assert_eq!(
        line_work(&query_link),
        MarkedLineWork {
            characters: 0,
            masked_items: 1,
            work: tail_len,
            is_definition: false,
        }
    );

    let def = format!("[d]: {} \"Checkout\"", query_address(4096));
    assert_eq!(
        line_work(&def),
        MarkedLineWork {
            characters: 0,
            masked_items: 0,
            work: def.len(),
            is_definition: true,
        }
    );

    for (line, expected) in [
        ("[d]: https://example.com/a", Some(5)),
        ("[d]: https://example.com/a \"Shot\"", Some(5)),
        ("[d]: /a 'Shot'", Some(5)),
        ("[d]: /a (Shot)", Some(5)),
        ("[d]: <https://example.com/a b> 'Shot'", Some(5)),
        ("[d]:/a", Some(4)),
        ("[d]:   /a \"t\"   ", Some(7)),
        ("[Run log]: /a", Some(11)),
        ("[d]: /a b", None),
        ("[d]: /a\t\"t\"", None),
        ("[d]: /a \"t", None),
        ("[d]: /a \"t\" b", None),
        ("[ ]: /a", None),
        ("[d]:", None),
        ("[d]: <a b", None),
        ("[d]: /a (t(t)", None),
        ("[d] /a", None),
        ("[`d`]: /a", None),
    ] {
        assert_eq!(
            get_marked_definition_address_start(line, 0, line.len()),
            expected,
            "{line:?}"
        );
    }

    // "&" and "]" cost nothing for marked; <...> pairs are masked items; tags look through.
    let amp = line_work("&amp; &#38; &copy; a] b]");
    assert_eq!((amp.characters, amp.masked_items), (0, 0));
    assert_eq!(
        (
            line_work("< b >").characters,
            line_work("< b >").masked_items
        ),
        (0, 1)
    );
    assert_eq!(line_work("<1> <2>").masked_items, 2);
    assert_eq!(
        (line_work("<b>").characters, line_work("<b>").masked_items),
        (1, 0)
    );

    // `@` email runs
    for (sample, runs) in [
        ("x aaaa@", 4 * 4),
        ("aaaa@bbb.cc", 4 * (4 + 6)),
        ("a.b+c-d@e", 7 * (7 + 1)),
        ("a@a@a@", 5),
        ("aaaa\\@", 0),
        ("@mention", 0),
    ] {
        assert_eq!(
            line_work(sample).work,
            get_word_punctuation_work(sample) + runs,
            "{sample:?}"
        );
    }

    // #7599 glued links, references, and badges
    for (piece, masked_items, tails) in [
        ("[a](b)", 1, 3),
        ("![a](b)", 1, 3),
        ("[a][s]", 1, 0),
        ("![Run][s]", 1, 0),
        ("[s][]", 1, 0),
        (BADGE, 2, BADGE.len() - "[![b]]".len()),
    ] {
        assert_eq!(
            line_work(&piece.repeat(100)),
            MarkedLineWork {
                characters: 0,
                masked_items: 100 * masked_items,
                work: 100 * tails,
                is_definition: false,
            },
            "{piece:?}"
        );
    }

    assert_eq!(line_work("x!y[a](b)").work, 9 + 3);
    assert_eq!(line_work("[a.b](c)").work, 8 + 3);
    assert_eq!(line_work("a!a![a](b)a!").work, 2 * 12 + 3);

    for badge in [
        BADGE,
        "[![b][s]](https://e.com)",
        "[![b](https://e.com/b.svg) build](https://e.com)",
    ] {
        let with_tail = format!("{badge} z");
        assert_eq!(
            get_marked_link_end(&with_tail, 0, with_tail.len()),
            Some(badge.len()),
            "{badge:?}"
        );
    }

    // U+2028 / U+2029 after `\` escapes nothing in marked labels/definitions.
    for sample in [
        format!("[a\\{LINE_SEPARATOR}](x) z"),
        format!("[a](<b\\{LINE_SEPARATOR}c>) z"),
        "[a\\\u{2029}](x) z".to_owned(),
    ] {
        assert_eq!(
            get_marked_link_end(&sample, 0, sample.len()),
            None,
            "{sample:?}"
        );
    }
    let sep_def = format!("[a\\{LINE_SEPARATOR}]: /x");
    assert_eq!(
        get_marked_definition_address_start(&sep_def, 0, sep_def.len()),
        None
    );
}

#[test]
fn email_limits_allow_ordinary_marked_shapes_and_hold_back_slow_ones() {
    let f = filler();
    let allowed = [
        references(270, "\n"),
        references(280, "\n"),
        references(1000, "\n"),
        references(1000, " "),
        format!("See [the dashboard]({}) for the run.", query_address(3400)),
        format!(
            "See [the dashboard]({}) for the run.",
            query_address(32 * 1024)
        ),
        format!(
            "See [the dashboard]({} \"Checkout\") for the run.",
            query_address(32 * 1024)
        ),
        format!(
            "See [the dashboard][d] for the run.\n\n[d]: {}",
            query_address(32 * 1024)
        ),
        format!("{f}{}", "Tom &amp; Jerry &copy; 2026 ".repeat(400)),
        format!("{f}{}", "[INFO] served a] ".repeat(400)),
        run_screenshots(1000),
        "[a](b)".repeat(700),
        "[a](b)".repeat(2700),
        format!("{}\n\n[a]: /a", "[a]".repeat(5400)),
        format!("{}\n\n[s]: /s.png", "![Run][s]".repeat(1800)),
        BADGE.repeat(390),
    ];
    for text in &allowed {
        assert!(
            held_back(text, EMAIL_SLOW_MARKDOWN_LIMITS).is_empty(),
            "should NOT hold back (len={}): {:?}",
            text.len(),
            &text[..text.len().min(60)]
        );
    }

    // Viewer & Slack profiles still count with count_as_marked = false.
    assert!(!held_back(&references(1000, "\n"), VIEWER_SLOW_MARKDOWN_LIMITS).is_empty());
    assert!(!held_back(&references(1000, "\n"), SLACK_SLOW_MARKDOWN_LIMITS).is_empty());

    let slow_shapes = [
        "[".repeat(4096),
        "[a ".repeat(1400),
        "*a ".repeat(1400),
        "`a".repeat(2048),
        "[a](".repeat(1024),
        "![a](".repeat(820),
        "[a](b)".repeat(6000),
        "_a".repeat(2048),
        "a!".repeat(2048),
        format!("x {}@", "a".repeat(4096)),
        format!("x {}@", "a.".repeat(2048)),
        "[*a*][s] ".repeat(600),
        format!("See [d].\n[d]: {}", "a!".repeat(2048)),
        format!("http://x.com{}", ".".repeat(4096)),
        references(2500, "\n"),
        "< b > ".repeat(4000),
        "\\€ ".repeat(6000),
        format!("[a\\{LINE_SEPARATOR}]({})", "a!".repeat(2048)),
        format!("[a](<\\{LINE_SEPARATOR}{}>)", "a!".repeat(2048)),
        format!("[a\\{LINE_SEPARATOR}]: {}", "a!".repeat(2048)),
    ];
    for shape in &slow_shapes {
        let full = format!("{f}{shape}");
        let held = held_back(&full, EMAIL_SLOW_MARKDOWN_LIMITS);
        assert!(
            !held.is_empty(),
            "expected slow shape held back: {:?}",
            &shape[..shape.len().min(60)]
        );
    }
}

#[test]
fn list_item_setext_accounting_matches_node_7598() {
    assert_eq!(MARKED_LIST_LINE_SHARE, 2);
    assert_eq!(run_work("- a\n  b\n  c"), vec![18]);
    assert_eq!(run_work("1. a\n   b\nc"), vec![18]);
    assert_eq!(run_work(&repeat_lines(3000, "aaa bbb")), vec![0]);
    assert_eq!(run_work(&repeat_lines(3000, "> aaa bbb")), vec![0]);
    assert_eq!(run_work(&repeat_lines(3000, "- aaa bbb")), vec![3000 * 5]);

    // Headings inside item cost nothing extra beyond "#".
    assert_eq!(
        run_work(&format!("- start\n{}", repeat_lines(3000, "  # aaa bbb"))),
        vec![4 + 3000]
    );

    // Loose item later paragraphs
    let loose_work = run_work(&format!(
        "- start\n\n{}\n{}",
        repeat_lines(1000, "  aaa bbb"),
        repeat_lines(1000, "    aaa bbb")
    ));
    assert_eq!(loose_work.len(), 3);
    assert_eq!(loose_work[1], (1000 * 10_000) / 2);
    assert_eq!(loose_work[2], (1000 * 12_000) / 2);

    // 1,000 references exact share
    let refs = references(1000, "\n");
    let para_len = refs.find("\n\n").unwrap_or(refs.len());
    let ref_run = measure_slow_markdown_runs(&refs, EMAIL_SLOW_MARKDOWN_LIMITS);
    assert_eq!(
        ref_run[0].inline_work,
        (1000 * (para_len + 1)).div_ceil(MARKED_MASKED_ITEM_SHARE)
    );
    assert!(ref_run[0].inline_work < SLOW_MARKDOWN_MAX_INLINE_WORK / 4);

    // All 18 SLOW_ITEMS from SlowMarkdownListItems.test.ts are held back.
    let slow_items = [
        (
            "one item of 3,000 lines",
            format!("- start\n{}", repeat_lines(3000, "  aaa bbb")),
        ),
        (
            "an ordered item",
            format!("1. start\n{}", repeat_lines(3000, "   aaa bbb")),
        ),
        (
            "lazy lines",
            format!("- start\n{}", repeat_lines(3000, "aaa bbb")),
        ),
        (
            "an item in a quote",
            format!("> - start\n{}", repeat_lines(3000, ">   aaa bbb")),
        ),
        (
            "an item in an item",
            format!("- a\n  - start\n{}", repeat_lines(3000, "    aaa bbb")),
        ),
        (
            "a loose item",
            format!("- start\n\n{}", repeat_lines(3000, "  aaa bbb")),
        ),
        (
            "a loose item, indented four",
            format!("- start\n\n{}", repeat_lines(3000, "    aaa bbb")),
        ),
        (
            "an empty fence, then text",
            format!("- a\n  ```\n  ```\n{}", repeat_lines(3000, "  aaa bbb")),
        ),
        (
            "a fence indented as code, then text",
            format!("- a\n      ```\n{}", repeat_lines(3000, "  aaa bbb")),
        ),
        (
            "white space after the marker",
            format!("-     a\n      ```\n{}", repeat_lines(3000, "  aaa bbb")),
        ),
        (
            "a nested item's fence, then its text",
            format!(
                "- a\n    - b\n      ```\n      ```\n{}",
                repeat_lines(3000, "      aaa bbb")
            ),
        ),
        (
            "a heading in the item",
            format!("- a\n  # h\n{}", repeat_lines(3000, "  aaa bbb")),
        ),
        (
            "a heading in a loose item",
            format!("- a\n\n  # h\n{}", repeat_lines(3000, "  aaa bbb")),
        ),
        (
            "a fence closed past a blank line, then text",
            format!(
                "- a\n  ```\n{}\n  ```\n{}",
                code_lines(100, "  "),
                repeat_lines(3000, "  aaa bbb")
            ),
        ),
        (
            "a fence closed only three columns in, then text",
            format!(
                "- ```\n      ```\n      ```\n  ````\n{}",
                repeat_lines(3000, "   aaa bbb")
            ),
        ),
        (
            "a fence in HTML, then text",
            format!("- a\n  <div>\n  ```\n\n{}", repeat_lines(3000, "  aaa bbb")),
        ),
        (
            "an empty item's lines",
            format!("-\n{}", repeat_lines(3000, "  aaa bbb")),
        ),
        (
            "an ordered item past ten",
            format!("10) a\n{}", repeat_lines(3000, " aaa bbb")),
        ),
    ];
    for (name, text) in &slow_items {
        assert!(
            !held_back(text, EMAIL_SLOW_MARKDOWN_LIMITS).is_empty(),
            "SLOW_ITEM must be held back: {name}"
        );
    }

    // All 14 ORDINARY_ITEMS from SlowMarkdownListItems.test.ts are NOT held back.
    let ordinary_items = [
        (
            "fenced code in an item",
            format!("- Error:\n  ```\n{}  ```\n", code_lines(2000, "  ")),
        ),
        (
            "fenced code in a loose item",
            format!("- Error:\n\n  ```\n{}  ```\n", code_lines(2000, "  ")),
        ),
        (
            "fenced code with blank line in loose item",
            format!(
                "- Error:\n\n  ```\n{}\n{}  ```\n\n  done\n",
                code_lines(1000, "  "),
                code_lines(1000, "  ")
            ),
        ),
        (
            "fenced code in an ordered item",
            format!("1. Step\n   ```\n{}   ```\n", code_lines(2000, "   ")),
        ),
        (
            "a tilde fence",
            format!("- Error:\n  ~~~\n{}  ~~~\n", code_lines(2000, "  ")),
        ),
        (
            "fenced code in an item in a quote",
            format!("> - Error:\n>   ```\n{}>   ```\n", code_lines(2000, ">   ")),
        ),
        (
            "items each with code",
            format!("- Step\n  ```\n{}  ```\n", code_lines(50, "  ")).repeat(40),
        ),
        (
            "a quote in an item",
            format!("- Note:\n{}", repeat_lines(2000, "  > aaa bbb")),
        ),
        (
            "nested one-line items",
            format!("- a\n{}", repeat_lines(2000, "  - aaa bbb")),
        ),
        ("3,600 one-line items", repeat_lines(3600, "- aaa bbb")),
        ("a paragraph of 3,600 lines", repeat_lines(3600, "aaa bbb")),
        ("a quote of 3,600 lines", repeat_lines(3600, "> aaa bbb")),
        (
            "an item of 300 lines of words",
            format!(
                "- a\n{}",
                repeat_lines(300, &format!("  {}", "word ".repeat(7)))
            ),
        ),
        (
            "a release note",
            format!(
                "## Changes\n\n{}",
                "- Fixed a bug in the probe\n  that dropped a check.\n".repeat(300)
            ),
        ),
    ];
    for (name, text) in &ordinary_items {
        assert!(
            held_back(text, EMAIL_SLOW_MARKDOWN_LIMITS).is_empty(),
            "ORDINARY_ITEM must NOT be held back: {name}"
        );
    }

    // Definition in unit vs paragraph continuation
    let q4k = query_address(4096);
    for ok_def in [
        format!("See [d].\n\n[d]: {q4k}"),
        format!("- [d]: {q4k}"),
        format!("> [d]: {q4k}"),
        format!("1. [d]: {q4k}"),
        format!("[a]: /a\n[b]: /b\n[d]: {q4k}"),
    ] {
        assert!(marked_work(&ok_def) < 4 * ok_def.len(), "{ok_def:.30}");
    }
    let q8k = query_address(8192);
    for bad_def in [
        format!("See [d].\n[d]: {q8k}"),
        format!("[a]: /a\nText\n[d]: {q8k}"),
        format!("> See [d].\n> [d]: {q8k}"),
    ] {
        assert!(
            marked_work(&bad_def) > SLOW_MARKDOWN_MAX_INLINE_WORK,
            "{bad_def:.30}"
        );
    }
}

#[test]
fn all_twenty_ordinary_email_markdown_samples_pass_without_being_held_back() {
    let fenced_log = (0..60)
        .map(|i| format!("2026-11-15T10:{:02}:00Z ERROR checkout request {i} failed: upstream timed out after 30000 ms", i % 60))
        .collect::<Vec<_>>()
        .join("\n");
    let release_note = (0..300)
        .map(|i| format!("- Fixed issue #{}: the probe dropped a check when the **monitor** had `{i}` [criteria](https://example.com/issues/{})", 7000 + i, 7000 + i))
        .collect::<Vec<_>>()
        .join("\n");
    let stack_trace = (0..300)
        .map(|i| {
            format!(
                "      at Object.handler (/app/src/routes/checkout{i}.ts:{}:15)",
                i + 10
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let item_200 = (0..200)
        .map(|i| format!("  the probe in region {i} saw the checkout endpoint time out twice"))
        .collect::<Vec<_>>()
        .join("\n");
    let refs_60 = (0..60)
        .map(|i| {
            if i % 2 == 0 {
                format!("![Shot {i}][s{}]", i % 7)
            } else {
                format!("[Run {i}][s{}]", i % 7)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let defs_7 = (0..7)
        .map(|i| format!("[s{i}]: https://ci.example.com/runs/{i}/shot.png"))
        .collect::<Vec<_>>()
        .join("\n");

    let samples: [(&str, String); 20] = [
        ("incident description", "## Checkout API is down\n\nThe **checkout** service returns `503` for *every* request since 10:42 UTC.\nSee [the dashboard](https://grafana.example.com/d/abc?orgId=1&from=now-1h) and <https://status.example.com>,\nor https://example.com/runbooks/checkout for the runbook.  \nPaged: @on-call (primary).".into()),
        ("lists nested and numbered", "- Impact\n  - EU customers cannot pay\n  - US customers see retries\n- Cause: a bad deploy\n\n1. Roll back `checkout@4.2.1`\n2. Purge the CDN\n3. Watch the error rate\n\n10) Ten\n11) Eleven".into()),
        ("loose list with code", "- **Response body:**\n\n  ```json\n  {\"error\": \"upstream timed out\", \"code\": 504}\n  ```\n\n- **Headers:**\n\n      content-type: application/json\n      x-request-id: 4f2a".into()),
        ("table", "| Host | State | Since |\n| --- | :---: | ---: |\n| web-01 | **down** | 10:42 |\n| web-02 | up | 09:00 |\n| db-01 | `degraded` | 10:40 |".into()),
        ("quote with list", "> From the customer:\n> - the page hangs\n> - then shows *Error 503*\n>\n> > Nested: we retried twice.".into()),
        ("fenced log", format!("Last lines of the log:\n\n```\n{fenced_log}\n```\n\nEnd of log.")),
        ("references and definitions", "See [the runbook][runbook], [the Runbook][RUNBOOK] and [status].\n![Home page][home] then [again][home].\n\n[runbook]: https://example.com/runbooks/checkout\n[status]: https://status.example.com \"Status page\"\n[home]: https://ci.example.com/runs/42/home.png 'Home'".into()),
        ("screenshot inline and ref", format!("Monitor is down - Timeout waiting for selector `#checkout`\n\n![Home](data:image/png;base64,{ONE_PIXEL_PNG})\n\n![Again][shot]\n\n[shot]: data:image/png;base64,{ONE_PIXEL_PNG}")),
        ("headings rules emphasis", "Root cause\n==========\n\nTimeline\n--------\n\n### 10:42\n\n***\n\nA ***strong and emphasised*** word, ~~struck~~, __bold__, _italic_,\nsnake_case_names and 2*3*4 stay as they are.".into()),
        ("escapes html entities", "Not a list: \\- item, not *emphasis*: \\*a\\*, a backslash: \\\\.\nRaw HTML is escaped: <img src=x onerror=\"alert(1)\"> <b>bold</b>.\nEntities: &amp; &lt; &copy; &#169; &nbsp;.\nA [link with **bold** text](https://example.com/a_b) and a [link with a title](https://example.com \"Title\").".into()),
        ("release note 300 items", format!("## What changed\n\n{release_note}")),
        ("list item 300-line stack trace", format!("- **Error:** `TypeError: Cannot read properties of undefined`\n  ```\n{stack_trace}\n  ```\n- Next step: roll back.")),
        ("list item 200 lines", format!("- {}\n- and then it recovered.", item_200.trim_start())),
        ("loose list item 3 paragraphs", format!("- First paragraph\n{}\n\n{}\n\n{}\n\n- Another item.", repeat_lines(60, "  of an item that runs on").trim_end(), repeat_lines(60, "  the second paragraph of it").trim_end(), repeat_lines(60, "  and the third").trim_end())),
        ("long log line with links at ends", format!("[Run 42](https://ci.example.com/runs/42) {}see [the trace](https://trace.example.com/t/abc) now", "GET /api/checkout 200 12ms ".repeat(2700))),
        ("long log line with bare address", format!("https://example.com/logs/{} {}done.", "a-".repeat(200), "request served in 12 ms ".repeat(3000))),
        ("paragraph 60 references", format!("{refs_60}\n\n{defs_7}")),
        ("task lists", "- [x] Page the on-call\n- [ ] Write the postmortem\n- [ ] [Update the status page](https://status.example.com)".into()),
        ("definitions in list and quote", "- See [one].\n\n  [one]: https://example.com/one\n\n> And [two].\n>\n> [two]: https://example.com/two".into()),
        ("empty whitespace", "   \n\n  ".into()),
    ];

    for (name, md) in &samples {
        assert!(
            held_back(md, EMAIL_SLOW_MARKDOWN_LIMITS).is_empty(),
            "OrdinaryEmailMarkdown sample '{name}' was unexpectedly held back by SlowMarkdown"
        );
        let html = render_email_markdown(md);
        assert!(
            !html.contains('\u{E010}'),
            "OrdinaryEmailMarkdown sample '{name}' leaked internal held token"
        );
    }
    // Verify the long log line keeps both endpoint links rendered cleanly as <a> tags!
    let long_links_html = render_email_markdown(&samples[14].1);
    assert!(long_links_html.contains("https://ci.example.com/runs/42"));
    assert!(long_links_html.contains("https://trace.example.com/t/abc"));
}
