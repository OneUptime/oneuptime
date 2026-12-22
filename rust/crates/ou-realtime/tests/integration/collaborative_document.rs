//! Unit tests for collaborative postmortem Markdown <-> Document <-> Yjs conversion,
//! three-way merge, mention extraction, and known-state edit rules.
//!
//! Mirrors OneUptime's `packages/Common/Tests/Utils/CollaborativeDocument/` and
//! `IncidentPostmortemDocumentEditRules.test.ts` suites.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_realtime::collaborative_document::{
    add_mark, escape_inline_text, escape_line_start, get_boolean_attribute, get_number_attribute,
    get_string_attribute, mark_type, node_type, write_inline, write_inline_code,
};
use ou_realtime::*;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use yrs::types::Attrs;
use yrs::updates::decoder::Decode as _;
use yrs::{
    merge_updates_v1, Any, Doc, ReadTxn as _, StateVector, Text as _, Transact as _, Update,
    Xml as _, XmlElementPrelim, XmlFragment as _, XmlOut, XmlTextPrelim,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const POSTMORTEM: &str = "## Summary\n\nThe primary Postgres node ran out of disk space at **09:12 UTC**.\n\n## Action items\n\n- [ ] Alert at 80% disk usage.\n- [x] Automate WAL archiving.";

const NODE_NOTE: &str = "## Impact\n\nCustomers could not sign in.";
const NODE_STATE: &str = "AQffnMWoDgAHAQdkZWZhdWx0AwdoZWFkaW5nBwDfnMWoDgAGBADfnMWoDgEGSW1wYWN0KADfnMWoDgAFbGV2ZWwBfQKH35zFqA4AAwlwYXJhZ3JhcGgHAN+cxagOCQYEAN+cxagOChxDdXN0b21lcnMgY291bGQgbm90IHNpZ24gaW4uAA==";
const RUST_FOLDED_STATE: &str = "AgffnMWoDgAHAQdkZWZhdWx0AwdoZWFkaW5nBwDfnMWoDgAGBADfnMWoDgEGSW1wYWN0KADfnMWoDgAFbGV2ZWwBfQKH35zFqA4AAwlwYXJhZ3JhcGgHAN+cxagOCQYEAN+cxagOChxDdXN0b21lcnMgY291bGQgbm90IHNpZ24gaW4uAYG5hKAIAITfnMWoDiYVIFNpZ24taW5zIHdvcmsgYWdhaW4uAA==";

fn text(s: &str) -> DocumentNode {
    create_text_node(s, Vec::new())
}

fn marked(s: &str, marks: Vec<DocumentMark>) -> DocumentNode {
    create_text_node(s, marks)
}

fn para(content: Vec<DocumentNode>) -> DocumentNode {
    DocumentNode::with_content(node_type::PARAGRAPH, content)
}

fn bold() -> DocumentMark {
    DocumentMark::simple(mark_type::BOLD)
}

fn italic() -> DocumentMark {
    DocumentMark::simple(mark_type::ITALIC)
}

fn strike() -> DocumentMark {
    DocumentMark::simple(mark_type::STRIKE)
}

fn code() -> DocumentMark {
    DocumentMark::simple(mark_type::CODE)
}

fn underline() -> DocumentMark {
    DocumentMark::simple(mark_type::UNDERLINE)
}

fn link(href: &str, title: Option<&str>) -> DocumentMark {
    let mut attrs = Map::new();
    attrs.insert("href".to_string(), json!(href));
    if let Some(t) = title {
        attrs.insert("title".to_string(), json!(t));
    }
    DocumentMark::with_attrs(mark_type::LINK, attrs)
}

fn mention_node(id: Value, label: &str) -> DocumentNode {
    let mut attrs = Map::new();
    attrs.insert("id".to_string(), id);
    attrs.insert("label".to_string(), json!(label));
    DocumentNode::with_attrs_and_content(node_type::MENTION, attrs, Vec::new())
}

fn only_block(md: &str) -> Result<DocumentNode, Box<dyn std::error::Error>> {
    let doc = markdown_to_document(md);
    assert_eq!(
        doc.content.len(),
        1,
        "expected 1 block for {md:?}, got {:?}",
        doc.content
    );
    Ok(doc.content.into_iter().next().ok_or("missing block")?)
}

fn expect_round_trip(doc: &DocumentNode) {
    let md = document_to_markdown(doc);
    let parsed = markdown_to_document(&md);
    assert_eq!(&parsed, doc, "round-trip mismatch for markdown:\n{md}");
}

// ============================================================================
// Markdown -> Document
// ============================================================================

#[test]
fn markdown_empty_becomes_one_empty_paragraph() {
    for empty in ["", "   ", "\n\n", "\r\n  \r\n"] {
        assert_eq!(
            markdown_to_document(empty),
            create_document(vec![para(Vec::new())])
        );
    }
}

#[test]
fn markdown_paragraph_entities_and_breaks() -> TestResult {
    assert_eq!(
        only_block(r#"Fish & chips < 5 > 3 "quoted" it's"#)?,
        para(vec![text(r#"Fish & chips < 5 > 3 "quoted" it's"#)])
    );
    assert_eq!(
        only_block("first line\nsecond line")?,
        para(vec![text("first line second line")])
    );
    for md in ["one  \ntwo", "one\\\ntwo"] {
        assert_eq!(
            only_block(md)?.content,
            vec![
                text("one"),
                DocumentNode::new(node_type::HARD_BREAK),
                text("two"),
            ]
        );
    }
    Ok(())
}

#[test]
fn markdown_headings_atx_and_setext() -> TestResult {
    for level in 1..=6u8 {
        let md = format!("{} Root cause", "#".repeat(usize::from(level)));
        let block = only_block(&md)?;
        assert_eq!(block.kind, node_type::HEADING);
        assert_eq!(block.attrs.get("level"), Some(&json!(level)));
        assert_eq!(block.content, vec![text("Root cause")]);
    }
    assert_eq!(
        only_block("Summary\n=======")?.attrs.get("level"),
        Some(&json!(1))
    );
    assert_eq!(
        only_block("Impact\n------")?.attrs.get("level"),
        Some(&json!(2))
    );
    Ok(())
}

#[test]
fn markdown_inline_marks_and_code_alone() -> TestResult {
    assert_eq!(
        only_block("**bold** *italic* _also_ ~~gone~~ `code`")?.content,
        vec![
            marked("bold", vec![bold()]),
            text(" "),
            marked("italic", vec![italic()]),
            text(" "),
            marked("also", vec![italic()]),
            text(" "),
            marked("gone", vec![strike()]),
            text(" "),
            marked("code", vec![code()]),
        ]
    );

    assert_eq!(
        only_block("***both*** and **bold _inside_**")?.content,
        vec![
            marked("both", vec![bold(), italic()]),
            text(" and "),
            marked("bold ", vec![bold()]),
            marked("inside", vec![bold(), italic()]),
        ]
    );

    assert_eq!(
        only_block("**`code`**")?.content,
        vec![marked("code", vec![code()])]
    );
    assert_eq!(
        only_block("`a < b && c`")?.content[0].text.as_deref(),
        Some("a < b && c")
    );
    Ok(())
}

#[test]
fn markdown_links_bare_urls_images_and_html() -> TestResult {
    assert_eq!(
        only_block(r#"[the runbook](https://example.com/run "Runbook") now"#)?.content,
        vec![
            marked(
                "the runbook",
                vec![link("https://example.com/run", Some("Runbook"))]
            ),
            text(" now"),
        ]
    );

    assert_eq!(
        only_block("See https://example.com")?.content,
        vec![
            text("See "),
            marked(
                "https://example.com",
                vec![link("https://example.com", None)]
            ),
        ]
    );

    let img_block = only_block(r#"![Disk graph](https://example.com/a.png#width=420 "Disk")"#)?;
    assert_eq!(img_block.content.len(), 1);
    assert_eq!(img_block.content[0].kind, node_type::IMAGE);
    assert_eq!(
        img_block.content[0].attrs.get("src"),
        Some(&json!("https://example.com/a.png#width=420"))
    );
    assert_eq!(
        img_block.content[0].attrs.get("alt"),
        Some(&json!("Disk graph"))
    );
    assert_eq!(
        img_block.content[0].attrs.get("title"),
        Some(&json!("Disk"))
    );

    assert_eq!(
        only_block("an <u>underlined</u> word<br>next")?.content,
        vec![
            text("an "),
            marked("underlined", vec![underline()]),
            text(" word"),
            DocumentNode::new(node_type::HARD_BREAK),
            text("next"),
        ]
    );

    assert_eq!(
        only_block("<div>raw</div>")?,
        para(vec![text("<div>raw</div>")])
    );

    assert_eq!(
        only_block(r"\*not bold\* and \# not a heading")?.content,
        vec![text("*not bold* and # not a heading")]
    );
    Ok(())
}

#[test]
fn markdown_lists_checklists_nested_and_mixed() -> TestResult {
    let bullet = only_block("- one\n- two")?;
    assert_eq!(bullet.kind, node_type::BULLET_LIST);
    assert_eq!(bullet, only_block("- one\n\n- two")?);

    let ordered = only_block("3. three\n4. four")?;
    assert_eq!(ordered.kind, node_type::ORDERED_LIST);
    assert_eq!(ordered.attrs.get("start"), Some(&json!(3)));
    assert_eq!(ordered.content.len(), 2);

    let nested = only_block("- parent\n  - child\n- sibling")?;
    let parent_types: Vec<&str> = nested.content[0]
        .content
        .iter()
        .map(|n| n.kind.as_str())
        .collect();
    assert_eq!(
        parent_types,
        vec![node_type::PARAGRAPH, node_type::BULLET_LIST]
    );

    let checklist = only_block("- [ ] Alert at 80%\n- [x] Rotate the key")?;
    assert_eq!(checklist.kind, node_type::TASK_LIST);
    assert_eq!(
        checklist.content[0].attrs.get("checked"),
        Some(&json!(false))
    );
    assert_eq!(
        checklist.content[1].attrs.get("checked"),
        Some(&json!(true))
    );

    let mixed = only_block("- [ ] todo\n- plain")?;
    assert_eq!(mixed.kind, node_type::BULLET_LIST);
    assert_eq!(mixed.content[0].content[0].content, vec![text("[ ] todo")]);

    let starts_with_code = only_block("- ```\n  code\n  ```")?;
    assert_eq!(starts_with_code.content[0].content[0], para(Vec::new()));
    assert_eq!(
        starts_with_code.content[0].content[1].kind,
        node_type::CODE_BLOCK
    );
    Ok(())
}

#[test]
fn markdown_code_blockquote_table_rule_and_crlf() -> TestResult {
    let code_block = only_block("```sql\nSELECT * FROM t WHERE a < 2;\n```")?;
    assert_eq!(code_block.kind, node_type::CODE_BLOCK);
    assert_eq!(code_block.attrs.get("language"), Some(&json!("sql")));
    assert_eq!(
        code_block.content,
        vec![text("SELECT * FROM t WHERE a < 2;")]
    );

    let empty_code = only_block("```\n```")?;
    assert_eq!(empty_code.attrs.get("language"), Some(&Value::Null));
    assert!(empty_code.content.is_empty());

    let quote = only_block("> We got lucky.\n>\n> - twice")?;
    assert_eq!(quote.kind, node_type::BLOCKQUOTE);
    assert_eq!(quote.content.len(), 2);
    assert_eq!(quote.content[0].kind, node_type::PARAGRAPH);
    assert_eq!(quote.content[1].kind, node_type::BULLET_LIST);

    let table = only_block("| When | What |\n| --- | --- |\n| 09:12 | **Disk** full |")?;
    assert_eq!(table.kind, node_type::TABLE);
    assert_eq!(table.content.len(), 2);
    assert_eq!(table.content[0].content[0].kind, node_type::TABLE_HEADER);
    assert_eq!(table.content[1].content[1].kind, node_type::TABLE_CELL);
    assert_eq!(
        table.content[1].content[1].content[0].content,
        vec![marked("Disk", vec![bold()]), text(" full")]
    );

    let hr_types: Vec<String> = markdown_to_document("one\n\n---\n\ntwo")
        .content
        .into_iter()
        .map(|n| n.kind)
        .collect();
    assert_eq!(
        hr_types,
        vec![
            node_type::PARAGRAPH,
            node_type::HORIZONTAL_RULE,
            node_type::PARAGRAPH
        ]
    );

    assert_eq!(
        markdown_to_document("# A\r\n\r\n- b\r\n- c"),
        markdown_to_document("# A\n\n- b\n- c")
    );
    Ok(())
}

#[test]
fn add_mark_dedups_and_orders() {
    assert_eq!(add_mark(&[italic()], bold()), vec![bold(), italic()]);
    assert_eq!(add_mark(&[bold()], bold()), vec![bold()]);
}

// ============================================================================
// Document -> Markdown
// ============================================================================

#[test]
fn document_to_markdown_marks_escaping_and_round_trips() {
    assert_eq!(document_to_markdown(&create_document(Vec::new())), "");
    assert_eq!(
        document_to_markdown(&create_document(vec![para(vec![text("   ")])])),
        ""
    );

    assert_eq!(
        document_to_markdown(&create_document(vec![para(vec![
            marked("bold", vec![bold()]),
            text(" "),
            marked("italic", vec![italic()]),
            text(" "),
            marked("gone", vec![strike()]),
            text(" "),
            marked("code", vec![code()]),
            text(" "),
            marked("under", vec![underline()]),
            text(" "),
            marked("site", vec![link("https://example.com", Some("Home"))]),
        ])])),
        r#"**bold** *italic* ~~gone~~ `code` <u>under</u> [site](https://example.com "Home")"#
    );

    // Whitespace hoisting around emphasis.
    assert_eq!(
        document_to_markdown(&create_document(vec![para(vec![
            text("a"),
            marked(" bold words ", vec![bold()]),
            text("b"),
        ])])),
        "a **bold words** b"
    );

    // Longest-run mark opens first.
    let nested = create_document(vec![para(vec![
        marked("both", vec![bold(), italic()]),
        marked(" just italic", vec![italic()]),
    ])]);
    assert_eq!(document_to_markdown(&nested), "***both** just italic*");
    expect_round_trip(&nested);

    expect_round_trip(&create_document(vec![para(vec![
        marked("one ", vec![italic()]),
        marked("two", vec![bold(), italic()]),
        marked(" three", vec![italic()]),
    ])]));

    // Tricky inline text round-trips literally.
    for words in [
        "*not italic* and **not bold**",
        "[not a link](example)",
        "![not an image](x.png)",
        "`not code`",
        "~~not struck~~ and ~one~",
        r"back\slash and C:\Users\me",
        "<u>not underline</u> and <div>",
        "a < b > c",
        "AT&T &amp; &copy; &#39;",
        "_leading and trailing_ but snake_case_name stays",
        "price: $5 | 10% off # not heading",
    ] {
        expect_round_trip(&create_document(vec![para(vec![text(words)])]));
    }

    // Line-start block syntax round-trips literally.
    for line in [
        "# Not a heading",
        "###### Not a heading either",
        "> not a quote",
        "- not a list",
        "+ not a list",
        "* not a list",
        "1. not a numbered list",
        "2) not one either",
        "---",
        "===",
        "    not code",
        "```not a fence",
    ] {
        expect_round_trip(&create_document(vec![para(vec![text(line.trim_start())])]));
    }

    expect_round_trip(&create_document(vec![para(vec![
        text("first"),
        DocumentNode::new(node_type::HARD_BREAK),
        text("# second"),
    ])]));
}

#[test]
fn document_to_markdown_mentions_comments_tables_code_and_full_postmortem() {
    // Mention renders as @Label.
    assert_eq!(
        document_to_markdown(&create_document(vec![para(vec![
            text("Thanks "),
            mention_node(json!("6f1e8f8e-2f1a-4e43-9c55-8d2f7c3c0a11"), "Alice Smith"),
            text("!"),
        ])])),
        "Thanks @Alice Smith!"
    );

    // Comment highlight is stripped.
    let mut comment_attrs = Map::new();
    comment_attrs.insert("threadId".to_string(), json!("t1"));
    assert_eq!(
        document_to_markdown(&create_document(vec![para(vec![
            text("The pool "),
            marked(
                "ran out",
                vec![DocumentMark::with_attrs(mark_type::COMMENT, comment_attrs)]
            ),
            text("."),
        ])])),
        "The pool ran out."
    );

    // Destination with spaces/parens wrapped in <...>.
    assert_eq!(
        document_to_markdown(&create_document(vec![para(vec![marked(
            "doc",
            vec![link("https://example.com/a b(1)", None)]
        )])])),
        "[doc](<https://example.com/a b(1)>)"
    );

    // Inline code fences & round-trip.
    assert_eq!(write_inline_code("a"), "`a`");
    assert_eq!(write_inline_code("a`b"), "``a`b``");
    assert_eq!(write_inline_code("`edge`"), "`` `edge` ``");
    assert_eq!(write_inline_code(" padded "), "`  padded  `");
    for value in ["a`b", "`edge`", " padded ", "``", "x ` y"] {
        expect_round_trip(&create_document(vec![para(vec![marked(
            value,
            vec![code()],
        )])]));
    }

    // Code block with inner triple backticks.
    let mut code_attrs = Map::new();
    code_attrs.insert("language".to_string(), json!("md"));
    let with_fence = create_document(vec![DocumentNode::with_attrs_and_content(
        node_type::CODE_BLOCK,
        code_attrs,
        vec![text("```\ninner\n```")],
    )]);
    assert_eq!(
        document_to_markdown(&with_fence),
        "````md\n```\ninner\n```\n````"
    );
    expect_round_trip(&with_fence);

    // Tables with escaped pipes.
    let table_md =
        "| When | What |\n| --- | --- |\n| 09:12 | Disk a\\|b **full** |\n| 09:35 | Resolved |";
    let table_doc = markdown_to_document(table_md);
    assert_eq!(document_to_markdown(&table_doc), table_md);
    expect_round_trip(&table_doc);

    // markdown_table_cell edge cases.
    assert_eq!(markdown_table_cell("a | b"), r"a \| b");
    assert_eq!(markdown_table_cell(r"C:\|"), r"C:\|");
    assert_eq!(markdown_table_cell(r"C:\\|"), r"C:\\\|");
    assert_eq!(markdown_table_cell(r"end\"), r"end\\");
    assert_eq!(markdown_table_cell("a\r\nb\nc\rd"), "a b c d");

    // Helper checks.
    assert_eq!(
        escape_inline_text("a*b`c[d]e~f\\g", false),
        "a\\*b\\`c\\[d]e\\~f\\\\g"
    );
    assert_eq!(escape_inline_text("[a]", true), "\\[a\\]");
    assert_eq!(
        escape_inline_text("snake_case _edge_", false),
        "snake_case \\_edge\\_"
    );
    assert_eq!(escape_line_start("# a"), "\\# a");
    assert_eq!(escape_line_start("#hashtag"), "#hashtag");
    assert_eq!(escape_line_start("12. a"), "12\\. a");
    assert_eq!(escape_line_start("1.5 seconds"), "1.5 seconds");
    assert_eq!(
        write_inline(
            &[
                text("a"),
                DocumentNode::new(node_type::HARD_BREAK),
                text("b")
            ],
            true
        ),
        "a b"
    );

    // Full postmortem round-trip.
    let full = [
        "## Summary",
        "",
        "The primary Postgres node ran out of disk space at **09:12 UTC**. Writes failed for *23 minutes*.",
        "",
        "## Timeline",
        "",
        "| Time | Event |",
        "| --- | --- |",
        "| 09:12 | Disk full |",
        "| 09:35 | Resolved |",
        "",
        "## Action items",
        "",
        "- [ ] Alert at 80% disk usage instead of 95%.",
        "- [x] Automate WAL archiving to object storage.",
        "",
        "> Where we got lucky: it was a Sunday.",
        "",
        "```sql",
        "SELECT pg_size_pretty(pg_database_size('app'));",
        "```",
    ]
    .join("\n");
    assert_eq!(document_to_markdown(&markdown_to_document(&full)), full);
}

// ============================================================================
// Document <-> Yjs & Three-way merge
// ============================================================================

#[test]
fn yjs_round_trip_node_interop_and_comment_preservation() -> TestResult {
    let expected = markdown_to_document(POSTMORTEM);
    let doc = create_ydoc_from_markdown(POSTMORTEM);
    assert_eq!(ydoc_to_document(&doc), expected);
    assert_eq!(ydoc_to_markdown(&doc), POSTMORTEM);

    // Node's exact serialized Yjs states read back cleanly as Markdown.
    let from_node = create_ydoc_from_state(&STANDARD.decode(NODE_STATE)?)?;
    assert_eq!(ydoc_to_markdown(&from_node), NODE_NOTE);
    let folded_node = create_ydoc_from_state(&STANDARD.decode(RUST_FOLDED_STATE)?)?;
    assert_eq!(
        ydoc_to_markdown(&folded_node),
        format!("{NODE_NOTE} Sign-ins work again.")
    );

    // Same Markdown again changes nothing.
    assert!(!apply_markdown_to_ydoc(&doc, POSTMORTEM));

    // Comment highlight on untouched block survives external edit.
    let fragment = doc.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
    {
        let mut txn = doc.transact_mut();
        let Some(XmlOut::Element(summary_el)) = fragment.get(&txn, 1) else {
            return Err("expected summary element".into());
        };
        let Some(XmlOut::Text(summary_txt)) = summary_el.get(&txn, 0) else {
            return Err("expected summary text".into());
        };
        let mut comment_map = HashMap::new();
        comment_map.insert("threadId".to_string(), Any::String("thread-1".into()));
        let mut attrs = Attrs::new();
        attrs.insert("comment--AbCdEfGh".into(), Any::Map(comment_map.into()));
        summary_txt.format(&mut txn, 4, 21, attrs);
    }

    assert!(apply_markdown_to_ydoc(
        &doc,
        &format!("{POSTMORTEM}\n\nOne more line.")
    ));
    let summary_after = &ydoc_to_document(&doc).content[1];
    assert_eq!(
        summary_after.content[1].text.as_deref(),
        Some("primary Postgres node")
    );
    assert_eq!(summary_after.content[1].marks.len(), 1);
    assert_eq!(summary_after.content[1].marks[0].kind, mark_type::COMMENT);
    assert_eq!(
        summary_after.content[1].marks[0].attrs.get("threadId"),
        Some(&json!("thread-1"))
    );
    assert_eq!(
        ydoc_to_markdown(&doc),
        format!("{POSTMORTEM}\n\nOne more line.")
    );

    // Stray top-level XmlText reads as paragraph.
    let loose = Doc::new();
    let loose_frag = loose.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
    {
        let mut txn = loose.transact_mut();
        loose_frag.insert(&mut txn, 0, XmlTextPrelim::new("loose words"));
    }
    assert_eq!(ydoc_to_markdown(&loose), "loose words");
    Ok(())
}

#[test]
fn three_way_merge_preserves_concurrent_edits_and_never_loses_text() {
    let run_merge = |base: &str, ours: &str, theirs: &str| -> (String, bool) {
        let doc = create_ydoc_from_markdown(base);
        apply_markdown_to_ydoc(&doc, ours);
        let changed = merge_markdown_into_y_fragment(&doc, Some(base), Some(theirs));
        (ydoc_to_markdown(&doc), changed)
    };

    assert_eq!(
        run_merge("A\n\nB", "A\n\nB", "A\n\nB changed\n\nC"),
        ("A\n\nB changed\n\nC".to_string(), true)
    );
    assert_eq!(
        run_merge(
            "Summary\n\nImpact\n\nRoot cause",
            "Summary, edited here\n\nImpact\n\nRoot cause",
            "Summary\n\nImpact\n\nRoot cause, from the API"
        )
        .0,
        "Summary, edited here\n\nImpact\n\nRoot cause, from the API"
    );
    assert_eq!(
        run_merge("A\n\nB", "New first\n\nA\n\nB", "A\n\nAdded after A\n\nB").0,
        "New first\n\nA\n\nAdded after A\n\nB"
    );
    assert_eq!(
        run_merge("A\n\nB\n\nC", "A\n\nB\n\nC", "A\n\nC").0,
        "A\n\nC"
    );
    assert_eq!(
        run_merge("A\n\nB\n\nC", "A\n\nB edited\n\nC", "A\n\nC").0,
        "A\n\nB edited\n\nC"
    );
    assert_eq!(
        run_merge("A\n\nB", "A\n\nB ours", "A\n\nB theirs").0,
        "A\n\nB ours\n\nB theirs"
    );
    assert_eq!(
        run_merge("A\n\nB", "A\n\nB ours", "A\n\nB"),
        ("A\n\nB ours".to_string(), false)
    );
    assert_eq!(run_merge("", "Ours", "Theirs").0, "Theirs\n\nOurs");
    assert_eq!(run_merge("A", "A", ""), (String::new(), true));

    // Rebase editing_started_markdown.
    assert_eq!(
        rebase_editing_started_markdown(None, Some("Before."), "After."),
        None
    );
    assert_eq!(
        rebase_editing_started_markdown(
            Some("## Summary\n\nDisk full."),
            Some("## Summary\n\nDisk full."),
            "## Summary\n\nDisk full.\n\n## Impact\n\nErrors."
        ),
        Some("## Summary\n\nDisk full.\n\n## Impact\n\nErrors.".to_string())
    );
    let rebased = rebase_editing_started_markdown(
        Some("## Summary\n\nDisk full."),
        Some("## Summary\n\nDisk full.\n\n## Timeline\n\n09:12"),
        "## Summary\n\nDisk full.\n\n## Timeline\n\n09:12\n\n## Impact\n\nErrors.",
    )
    .unwrap_or_default();
    assert!(rebased.contains("## Impact"), "{rebased}");
    assert!(!rebased.contains("## Timeline"), "{rebased}");
}

// ============================================================================
// Mentions extraction (#14116)
// ============================================================================

#[test]
fn mentions_extraction_from_document_and_single_updates() -> TestResult {
    let alice = "6f1e8f8e-2f1a-4e43-9c55-8d2f7c3c0a11";
    let bob = "7a2e8f8e-2f1a-4e43-9c55-8d2f7c3c0a22";
    let carol = "8b3e8f8e-2f1a-4e43-9c55-8d2f7c3c0a33";

    // Document-wide mentions: dedup, order, lowercase, skips invalid UUIDs.
    let doc_node = create_document(vec![
        para(vec![
            mention_node(json!(bob.to_ascii_uppercase()), "Bob"),
            mention_node(json!(alice), "Alice"),
            mention_node(json!("not-an-id"), "Nobody"),
        ]),
        DocumentNode::with_content(
            node_type::BULLET_LIST,
            vec![DocumentNode::with_content(
                node_type::LIST_ITEM,
                vec![para(vec![mention_node(json!(bob), "Bob again")])],
            )],
        ),
    ]);
    assert_eq!(get_mentioned_ids(&doc_node), vec![bob, alice]);

    // Helper: create a page holding a shared document.
    let open_page = || -> Result<Doc, Box<dyn std::error::Error>> {
        let seed = encode_ydoc_state(&create_ydoc_from_markdown("## Summary\n\nShared."));
        Ok(create_ydoc_from_state(&seed)?)
    };

    // Helper: run a mutation on `page` and return the resulting v1 update.
    let capture = |page: &Doc, f: &dyn Fn(&Doc)| -> Vec<u8> {
        let before = page.transact().state_vector();
        f(page);
        page.transact().encode_state_as_update_v1(&before)
    };

    // Insert paragraph with emoji (UTF-16 surrogate pair!) + mentions to test UTF-16 clock alignment.
    let page = open_page()?;
    let update = capture(&page, &|p| {
        let mut doc = ydoc_to_document(p);
        doc.content.push(para(vec![
            text("📘 Owner: "),
            mention_node(json!(bob.to_ascii_uppercase()), "Bob"),
            text(", with "),
            mention_node(json!(alice), "Alice"),
            mention_node(json!(format!(" {bob} ")), "Bob again"),
        ]));
        apply_document_to_y_fragment(p, &doc);
    });
    assert_eq!(get_mentioned_ids_inserted_by(&update), vec![bob, alice]);

    // Typing plain text mentions nobody.
    let page = open_page()?;
    let plain_update = capture(&page, &|p| {
        apply_markdown_to_ydoc(p, "## Summary\n\nShared.\n\n- [ ] Rotate disk.");
    });
    assert!(get_mentioned_ids_inserted_by(&plain_update).is_empty());

    // Editing beside or modifying an existing mention mentions nobody anew.
    let page = open_page()?;
    let _ = capture(&page, &|p| {
        let mut doc = ydoc_to_document(p);
        doc.content
            .push(para(vec![mention_node(json!(alice), "Alice")]));
        apply_document_to_y_fragment(p, &doc);
    });
    let beside_update = capture(&page, &|p| {
        let frag = p.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
        let mut txn = p.transact_mut();
        if let Some(XmlOut::Element(p_el)) = frag.get(&txn, 2) {
            p_el.insert(&mut txn, 0, XmlTextPrelim::new("Thanks "));
        }
    });
    assert!(get_mentioned_ids_inserted_by(&beside_update).is_empty());

    let reattr_update = capture(&page, &|p| {
        let frag = p.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
        let mut txn = p.transact_mut();
        if let Some(XmlOut::Element(p_el)) = frag.get(&txn, 2) {
            if let Some(XmlOut::Element(m_el)) = p_el.get(&txn, 1) {
                m_el.insert_attribute(&mut txn, "id", Any::String(carol.into()));
            }
        }
    });
    assert!(get_mentioned_ids_inserted_by(&reattr_update).is_empty());

    // Mention inserted and deleted in the same update -> no mention.
    let page = open_page()?;
    let deleted_same_update = capture(&page, &|p| {
        let mut doc = ydoc_to_document(p);
        doc.content
            .push(para(vec![mention_node(json!(alice), "Alice")]));
        apply_document_to_y_fragment(p, &doc);
        let frag = p.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
        let mut txn = p.transact_mut();
        let last = frag.len(&txn).saturating_sub(1);
        frag.remove_range(&mut txn, last, 1);
    });
    assert!(get_mentioned_ids_inserted_by(&deleted_same_update).is_empty());

    // Merged updates: inserted then removed removes that mention.
    let page = open_page()?;
    let u1 = capture(&page, &|p| {
        let mut doc = ydoc_to_document(p);
        doc.content
            .push(para(vec![mention_node(json!(alice), "Alice")]));
        apply_document_to_y_fragment(p, &doc);
    });
    let u2 = capture(&page, &|p| {
        let mut doc = ydoc_to_document(p);
        doc.content.push(para(vec![
            mention_node(json!(bob), "Bob"),
            mention_node(json!(alice), "Alice"),
        ]));
        apply_document_to_y_fragment(p, &doc);
    });
    let u3 = capture(&page, &|p| {
        let frag = p.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
        let mut txn = p.transact_mut();
        let last = frag.len(&txn).saturating_sub(1);
        frag.remove_range(&mut txn, last, 1);
    });
    assert_eq!(
        get_mentioned_ids_inserted_by(&merge_updates_v1([u1.as_slice(), u2.as_slice()])?),
        vec![alice, bob]
    );
    assert_eq!(
        get_mentioned_ids_inserted_by(&merge_updates_v1([
            u1.as_slice(),
            u2.as_slice(),
            u3.as_slice()
        ])?),
        vec![alice]
    );

    // Non-mention element with id attr -> nobody; invalid/numeric id -> skipped; malformed bytes -> empty.
    let page = open_page()?;
    let non_mention = capture(&page, &|p| {
        let frag = p.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
        let mut txn = p.transact_mut();
        let el = frag.insert(&mut txn, 0, XmlElementPrelim::empty(node_type::PARAGRAPH));
        el.insert_attribute(&mut txn, "id", Any::String(alice.into()));
    });
    assert!(get_mentioned_ids_inserted_by(&non_mention).is_empty());

    let page = open_page()?;
    let mixed_ids = capture(&page, &|p| {
        let mut doc = ydoc_to_document(p);
        doc.content.push(para(vec![
            mention_node(json!("not-an-id"), "Nobody"),
            mention_node(json!(42), "Number"),
            DocumentNode::new(node_type::MENTION),
            mention_node(json!(carol), "Carol"),
        ]));
        apply_document_to_y_fragment(p, &doc);
    });
    assert_eq!(get_mentioned_ids_inserted_by(&mixed_ids), vec![carol]);

    for garbage in [&[][..], &[255, 255, 255][..], b"not a yjs update"] {
        assert!(get_mentioned_ids_inserted_by(garbage).is_empty());
    }

    // mark_name_from_attribute & author grouping & context.
    assert_eq!(mark_name_from_attribute("comment--AbCdEfGh"), "comment");
    assert_eq!(mark_name_from_attribute("bold"), "bold");
    assert_eq!(mark_name_from_attribute("my--mark"), "my--mark");

    let mut by_map = HashMap::new();
    by_map.insert(carol.to_string(), alice.to_string());
    let grouped = group_mentions_by_author(
        &[carol.to_string(), bob.to_string()],
        &by_map,
        &[alice.to_string(), bob.to_string()],
    );
    assert_eq!(
        grouped,
        vec![
            PostmortemMentionsByAuthor {
                mentioned_by_user_id: Some(alice.to_string()),
                user_ids: vec![carol.to_string()],
            },
            PostmortemMentionsByAuthor {
                mentioned_by_user_id: None,
                user_ids: vec![bob.to_string()],
            },
        ]
    );

    let ctx_state = encode_ydoc_state(&page);
    assert!(get_mention_context(&ctx_state, &[carol.to_string()]).contains("@Carol"));
    Ok(())
}

// ============================================================================
// Known-state edit rules (#14117)
// ============================================================================

#[test]
fn known_state_distinguishes_rejoined_deletions_from_real_edits() -> TestResult {
    let server = create_ydoc_from_markdown("One line.\n\nAnother line.");
    apply_markdown_to_ydoc(&server, "One line.");
    let stored = encode_ydoc_state(&server);
    let known = read_known_document_state(&stored)?;

    // Re-sent own state is known.
    assert!(is_same_document_state(
        &stored,
        &merge_updates_v1([stored.as_slice(), stored.as_slice()])?
    )?);
    assert!(is_known_to_document(&stored, &known)?);

    // A page that loaded the document and typed nothing sends back deletions against server SV.
    let page = Doc::new();
    page.transact_mut()
        .apply_update(Update::decode_v1(&stored)?)?;
    let server_sv = StateVector::decode_v1(&known.state_vector)?;
    let missing = page.transact().encode_state_as_update_v1(&server_sv);
    assert!(
        missing.len() > 2,
        "deletions should travel in missing update"
    );
    assert!(is_same_document_state(
        &stored,
        &merge_updates_v1([stored.as_slice(), missing.as_slice()])?
    )?);
    assert!(!adds_content(&missing, &stored)?);
    assert!(is_known_to_document(&missing, &known)?);

    // Words typed are NOT known.
    apply_markdown_to_ydoc(&page, "One line.\n\nMore.");
    let typed = page.transact().encode_state_as_update_v1(&server_sv);
    assert!(!is_known_to_document(&typed, &known)?);
    assert!(!is_same_document_state(
        &stored,
        &merge_updates_v1([stored.as_slice(), typed.as_slice()])?
    )?);

    // Words deleted are NOT known even though no new content is inserted.
    let server2 = create_ydoc_from_markdown("One line.\n\nAnother line.");
    let stored2 = encode_ydoc_state(&server2);
    let known2 = read_known_document_state(&stored2)?;
    let page2 = Doc::new();
    page2
        .transact_mut()
        .apply_update(Update::decode_v1(&stored2)?)?;
    let before2 = page2.transact().state_vector();
    apply_markdown_to_ydoc(&page2, "One line.");
    let deletion_only = page2.transact().encode_state_as_update_v1(&before2);
    assert!(!is_known_to_document(&deletion_only, &known2)?);
    assert!(!is_same_document_state(
        &stored2,
        &merge_updates_v1([stored2.as_slice(), deletion_only.as_slice()])?
    )?);

    // Out-of-order edit whose predecessor never arrived still adds content.
    let server3 = create_ydoc_from_markdown("One line.");
    let stored3 = encode_ydoc_state(&server3);
    let page3 = Doc::new();
    page3
        .transact_mut()
        .apply_update(Update::decode_v1(&stored3)?)?;
    apply_markdown_to_ydoc(&page3, "One line.\n\nTwo.");
    let after_first = page3.transact().state_vector();
    apply_markdown_to_ydoc(&page3, "One line.\n\nTwo.\n\nThree.");
    let second_only = page3.transact().encode_state_as_update_v1(&after_first);
    assert!(adds_content(&second_only, &stored3)?);

    Ok(())
}

#[test]
fn collaborative_document_attributes_markdown_yjs_and_merge_edge_cases() -> TestResult {
    // 1. Attribute accessors across String, Number, Bool, empty, and non-matching types.
    let mut attrs = Map::new();
    attrs.insert("str".to_string(), json!("hello"));
    attrs.insert("num".to_string(), json!(42));
    attrs.insert("num_str".to_string(), json!(" 3.5 "));
    attrs.insert("blank_str".to_string(), json!("   "));
    attrs.insert("bad_num".to_string(), json!("nan-text"));
    attrs.insert("flag_bool".to_string(), json!(true));
    attrs.insert("flag_str".to_string(), json!("true"));
    attrs.insert("flag_false".to_string(), json!("false"));
    attrs.insert("obj".to_string(), json!({"k": 1}));

    assert_eq!(
        get_string_attribute(&attrs, "str").as_deref(),
        Some("hello")
    );
    assert_eq!(get_string_attribute(&attrs, "num").as_deref(), Some("42"));
    assert_eq!(get_string_attribute(&attrs, "flag_bool"), None);

    assert_eq!(get_number_attribute(&attrs, "num"), Some(42.0));
    assert_eq!(get_number_attribute(&attrs, "num_str"), Some(3.5));
    assert_eq!(get_number_attribute(&attrs, "blank_str"), None);
    assert_eq!(get_number_attribute(&attrs, "bad_num"), None);
    assert_eq!(get_number_attribute(&attrs, "flag_bool"), None);

    assert!(get_boolean_attribute(&attrs, "flag_bool"));
    assert!(get_boolean_attribute(&attrs, "flag_str"));
    assert!(!get_boolean_attribute(&attrs, "flag_false"));
    assert!(!get_boolean_attribute(&attrs, "obj"));

    // 2. Plain text & emptiness helpers across HardBreak, Mention (id fallback), Image, HR, Table.
    let mut id_only_mention = Map::new();
    id_only_mention.insert("id".to_string(), json!("user-99"));
    let mut img_attrs = Map::new();
    img_attrs.insert("src".to_string(), json!("https://example.com/a.png"));
    img_attrs.insert("alt".to_string(), json!("Latency Chart"));
    img_attrs.insert("title".to_string(), json!("P99"));
    let rich_doc = create_document(vec![
        para(vec![
            text("Line 1"),
            DocumentNode::new(node_type::HARD_BREAK),
            DocumentNode::with_attrs_and_content(node_type::MENTION, id_only_mention, Vec::new()),
            text(" "),
            DocumentNode::with_attrs_and_content(node_type::IMAGE, img_attrs.clone(), Vec::new()),
        ]),
        DocumentNode::new(node_type::HORIZONTAL_RULE),
    ]);
    let plain = get_document_plain_text(&rich_doc);
    assert!(plain.contains("Line 1\n@user-99 Latency Chart"), "{plain}");
    assert!(!is_document_empty(&rich_doc));
    assert!(is_document_empty(&create_document(vec![para(vec![text(
        "   "
    )])])));
    assert!(!is_document_empty(&create_document(vec![
        DocumentNode::new(node_type::HORIZONTAL_RULE)
    ])));
    assert!(!is_document_empty(&create_document(vec![
        DocumentNode::new(node_type::TABLE)
    ])));
    assert!(!is_document_empty(&create_document(vec![para(vec![
        DocumentNode::with_attrs_and_content(node_type::IMAGE, img_attrs, Vec::new())
    ])])));

    // 3. Markdown -> Document -> Markdown across bare URLs, inline/block HTML, mixed task lists,
    // headings H1-H6, indented code, empty blockquote, CRLF/CR, and image alt code/breaks.
    let complex_md = concat!(
        "# H1\r\n",
        "## H2\r",
        "### H3\n",
        "#### H4\n",
        "##### H5\n",
        "###### H6\n\n",
        "Visit https://example.com/path(1)) and http://plain.test?!.,:*_~'\" and foohttps://skip.test and https:///nohost.\n\n",
        "<u>underlined</u> <br> <br/> <br /> <span>raw</span>\n\n",
        "<div>\nhtml block\n</div>\n\n",
        "![alt `code` <b>tag</b>\nsoft  \nhard](https://example.com/pic.png \"Photo\")\n\n",
        "- [x] checked item\n- plain item\n- [ ] unchecked item\n\n",
        "5. fifth\n6. sixth\n\n",
        ">\n\n",
        "    indented code\n\n",
        "````rust\n```nested```\n````\n",
    );
    let parsed = markdown_to_document(complex_md);
    let roundtrip = document_to_markdown(&parsed);
    assert!(
        roundtrip.contains("https://example.com/path(1)"),
        "{roundtrip}"
    );
    assert!(roundtrip.contains("http://plain.test"), "{roundtrip}");
    assert!(roundtrip.contains("<u>underlined</u>"), "{roundtrip}");
    assert!(roundtrip.contains("5. fifth"), "{roundtrip}");
    assert!(roundtrip.contains("````rust"), "{roundtrip}");

    // 4. document_to_markdown edge cases: non-doc root, unknown inline & block nodes, heading in table,
    // empty heading, empty task/list items, tight sublist/code inside list item, empty table, newline in text,
    // leading/trailing spaces inside marked runs.
    let single_para = para(vec![
        marked(" bold ", vec![DocumentMark::simple(mark_type::BOLD)]),
        text("mid\nline"),
        DocumentNode::with_content("customInline", vec![text("fallback")]),
    ]);
    let single_md = document_to_markdown(&single_para);
    assert!(single_md.contains("**bold**"), "{single_md}");
    assert!(single_md.contains("fallback"), "{single_md}");

    let edge_doc = create_document(vec![
        DocumentNode::with_attrs_and_content(node_type::HEADING, Map::new(), Vec::new()),
        DocumentNode::with_content(
            node_type::TASK_LIST,
            vec![DocumentNode::with_attrs_and_content(
                node_type::TASK_ITEM,
                Map::new(),
                Vec::new(),
            )],
        ),
        DocumentNode::with_content(
            node_type::BULLET_LIST,
            vec![
                DocumentNode::with_content(node_type::LIST_ITEM, Vec::new()),
                DocumentNode::with_content(
                    node_type::LIST_ITEM,
                    vec![
                        para(vec![text("parent")]),
                        DocumentNode::with_content(node_type::CODE_BLOCK, vec![text("echo hi")]),
                    ],
                ),
            ],
        ),
        DocumentNode::with_content(
            node_type::BLOCKQUOTE,
            vec![para(vec![text("q1")]), para(vec![text("q2")])],
        ),
        DocumentNode::with_content(node_type::TABLE, Vec::new()),
        DocumentNode::with_content(
            node_type::TABLE,
            vec![DocumentNode::with_content(
                node_type::TABLE_ROW,
                vec![DocumentNode::with_content(
                    node_type::TABLE_CELL,
                    vec![DocumentNode::with_attrs_and_content(
                        node_type::HEADING,
                        Map::new(),
                        vec![text("CellHeading")],
                    )],
                )],
            )],
        ),
        DocumentNode::with_content("customBlock", vec![para(vec![text("nested")])]),
        DocumentNode::with_content("customInlineWrap", vec![text("inline-wrap")]),
    ]);
    let edge_md = document_to_markdown(&edge_doc);
    assert!(edge_md.contains("- [ ]"), "{edge_md}");
    assert!(edge_md.contains("| CellHeading |"), "{edge_md}");
    assert!(edge_md.contains("nested"), "{edge_md}");
    assert!(edge_md.contains("inline-wrap"), "{edge_md}");

    // 5. Yjs Any conversions (Null, Float, u64 > i64::MAX, Array, Map, Buffer, ychange skip, Bool(false) mark, top-level XmlText).
    let ydoc = Doc::new();
    {
        let frag = ydoc.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
        let mut txn = ydoc.transact_mut();
        let el = frag.insert(&mut txn, 0, XmlElementPrelim::empty(node_type::PARAGRAPH));
        el.insert_attribute(&mut txn, "ychange", Any::String("skip-me".into()));
        el.insert_attribute(&mut txn, "nullAttr", Any::Null);
        el.insert_attribute(&mut txn, "floatAttr", Any::Number(2.5.into()));
        el.insert_attribute(
            &mut txn,
            "arrAttr",
            Any::Array(vec![Any::Null, Any::Bool(true), Any::from(7i64)].into()),
        );
        let mut inner_map = HashMap::new();
        inner_map.insert("nested".to_string(), Any::String("v".into()));
        el.insert_attribute(&mut txn, "mapAttr", Any::Map(inner_map.into()));
        el.insert_attribute(&mut txn, "bufAttr", Any::Buffer(vec![1u8, 2].into()));
        let t = el.insert(&mut txn, 0, XmlTextPrelim::new(""));
        let mut a = Attrs::new();
        a.insert("bold".into(), Any::Bool(false));
        a.insert("italic".into(), Any::Bool(true));
        t.insert_with_attributes(&mut txn, 0, "hello", a);
        let _top_text = frag.insert(&mut txn, 1, XmlTextPrelim::new("top-level-text"));
    }
    let from_y = ydoc_to_document(&ydoc);
    assert_eq!(from_y.content.len(), 2);
    assert!(!from_y.content[0].attrs.contains_key("ychange"));
    assert!(!from_y.content[0].attrs.contains_key("bufAttr"));
    assert_eq!(from_y.content[0].attrs.get("floatAttr"), Some(&json!(2.5)));

    // Write back node carrying u64 > i64::MAX, float, array, nested object, and null attrs.
    let mut big_attrs = Map::new();
    big_attrs.insert("u64max".to_string(), json!(u64::MAX));
    big_attrs.insert("flt".to_string(), json!(1.25));
    big_attrs.insert("arr".to_string(), json!([1, null, "x"]));
    big_attrs.insert("obj".to_string(), json!({"a": 1, "b": null}));
    big_attrs.insert("nul".to_string(), Value::Null);
    let big_doc = create_document(vec![DocumentNode::with_attrs_and_content(
        node_type::PARAGRAPH,
        big_attrs,
        vec![text("ok")],
    )]);
    let ydoc2 = Doc::new();
    assert!(apply_document_to_y_fragment(&ydoc2, &big_doc));
    // Re-applying identical doc is a no-op (returns false).
    assert!(!apply_document_to_y_fragment(&ydoc2, &big_doc));

    // Exceeding MAX_BLOCK_COMPARISONS falls back to full replacement cleanly.
    let many_a: Vec<DocumentNode> = (0..180)
        .map(|i| para(vec![text(&format!("a-{i}"))]))
        .collect();
    let many_b: Vec<DocumentNode> = (0..180)
        .map(|i| para(vec![text(&format!("b-{i}"))]))
        .collect();
    let big_ydoc = Doc::new();
    assert!(apply_document_to_y_fragment(
        &big_ydoc,
        &create_document(many_a)
    ));
    assert!(apply_document_to_y_fragment(
        &big_ydoc,
        &create_document(many_b)
    ));
    assert!(ydoc_to_markdown(&big_ydoc).contains("b-179"));

    // 6. Three-way merge edge cases: unchanged, delete-all leaves empty paragraph, concurrent delete of same block,
    // merge_note_into_state unchanged vs changed, rebase_editing_started_markdown None vs Some,
    // to_mentioned_by_user_ids_json & get_mention_context edge cases.
    let d_merge = create_ydoc_from_markdown("One\n\nTwo\n\nThree");
    assert!(!merge_markdown_into_y_fragment(
        &d_merge,
        Some("One\n\nTwo\n\nThree"),
        Some("One\n\nTwo\n\nThree")
    ));
    // Local deleted "Two", remote also deleted "Two" and inserted "TwoB" after it.
    apply_markdown_to_ydoc(&d_merge, "One\n\nThree");
    assert!(merge_markdown_into_y_fragment(
        &d_merge,
        Some("One\n\nTwo\n\nThree"),
        Some("One\n\nTwoB\n\nThree")
    ));
    assert!(ydoc_to_markdown(&d_merge).contains("TwoB"));
    // Deleting every block leaves a valid empty paragraph.
    let d_all = create_ydoc_from_markdown("Solo");
    assert!(merge_markdown_into_y_fragment(
        &d_all,
        Some("Solo"),
        Some("")
    ));
    assert_eq!(ydoc_to_markdown(&d_all), "");

    let base_state = encode_ydoc_state(&create_ydoc_from_markdown("Alpha"));
    assert_eq!(
        merge_note_into_state(&base_state, Some("Alpha"), "Alpha")?,
        None
    );
    let merged = merge_note_into_state(&base_state, Some("Alpha"), "Alpha\n\nBeta")?;
    assert!(merged.is_some());
    assert_eq!(rebase_editing_started_markdown(None, Some("A"), "B"), None);
    assert_eq!(
        rebase_editing_started_markdown(Some("A\n\nLocal"), Some("A"), "A\n\nRemote").as_deref(),
        Some("A\n\nRemote\n\nLocal")
    );
    assert_eq!(
        to_mentioned_by_user_ids_json(&[], Some(uuid::Uuid::new_v4())),
        None
    );
    assert_eq!(
        to_mentioned_by_user_ids_json(&["a".to_string()], None),
        None
    );
    assert_eq!(get_mention_context(b"bad-state", &["a".to_string()]), "");
    assert_eq!(
        get_mention_context(
            &base_state,
            &["11111111-1111-1111-1111-111111111111".to_string()]
        ),
        ""
    );

    // 7. Markdown soft breaks, bare URLs (http/https + trailing punct + inside links),
    // code mark overriding other marks, adjacent identical-mark text joining, and rich block round-trips.
    let rich_md = concat!(
        "Line one\n  line two\n\n",
        "See http://a.example.com/x(1). and https://b.example.com/y?k=1, inside [link](https://c.example.com).\n\n",
        "***`code-wins`*** ~~strike~~ **bold** *italic* ![alt](https://img.example.com/a.png \"title\")\n\n",
        "---\n\n",
        "1. first\n   1. nested\n2. second\n\n",
        "- [x] done\n- [ ] todo\n\n",
        "> quoted\n> continued\n\n",
        "| Col A | Col B |\n| --- | --- |\n| `c` | **b** |\n",
    );
    let rich_doc = markdown_to_document(rich_md);
    let rich_ydoc = create_ydoc_from_markdown(rich_md);
    let rt_doc = ydoc_to_document(&rich_ydoc);
    assert_eq!(rt_doc.content.len(), rich_doc.content.len());
    let rt_md = document_to_markdown(&rt_doc);
    assert!(rt_md.contains("http://a.example.com/x(1)"));
    assert!(rt_md.contains("https://b.example.com/y?k=1"));
    assert!(rt_md.contains("`code-wins`"));
    assert!(rt_md.contains("Line one line two"));

    // Explicit adjacent text nodes with identical marks & empty text node join cleanly.
    let mut joined_doc = create_document(vec![para(vec![
        create_text_node("a", vec![DocumentMark::simple(mark_type::BOLD)]),
        create_text_node("", vec![DocumentMark::simple(mark_type::BOLD)]),
        create_text_node("b", vec![DocumentMark::simple(mark_type::BOLD)]),
    ])]);
    let joined_ydoc = Doc::new();
    assert!(apply_document_to_y_fragment(&joined_ydoc, &joined_doc));
    assert_eq!(ydoc_to_markdown(&joined_ydoc), "**ab**");

    // Unknown/custom XML element and mention node with context extraction.
    let mut m_attrs = Map::new();
    m_attrs.insert(
        "id".to_string(),
        json!("22222222-2222-2222-2222-222222222222"),
    );
    m_attrs.insert("label".to_string(), json!("Alice"));
    joined_doc.content.push(para(vec![
        text("Paging "),
        DocumentNode::with_attrs_and_content(node_type::MENTION, m_attrs, Vec::new()),
        text(" now."),
    ]));
    let mention_ydoc = Doc::new();
    assert!(apply_document_to_y_fragment(&mention_ydoc, &joined_doc));
    let mention_state = encode_ydoc_state(&mention_ydoc);
    let ctx = get_mention_context(
        &mention_state,
        &["22222222-2222-2222-2222-222222222222".to_string()],
    );
    assert!(ctx.contains("Alice"), "{ctx}");
    Ok(())
}
