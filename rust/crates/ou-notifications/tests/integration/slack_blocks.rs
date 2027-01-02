//! Slack Block Kit builder (`build_slack_blocks`, `slack_image_block`) and the
//! Slack host pins, checked block by block against what Slack accepts and what
//! Node's `SlackUtil` / `SlackInlineImages` build.

use ou_markdown::{
    SLACK_MAX_BLOCKS_PER_MESSAGE, SLACK_SECTION_TEXT_MAX_LENGTH, SLACK_TRUNCATED_SECTION_NOTE,
};
use ou_notifications::slack::{
    build_slack_blocks, is_valid_slack_incoming_webhook_url, is_valid_slack_upload_url,
    markdown_to_webhook_text, slack_blocks_of_long_message, slack_image_block, slack_messages,
    SlackBlockInput, SlackButton,
};
use serde_json::{json, Value};
use std::collections::HashMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TINY_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn png_uri() -> String {
    format!("data:image/png;base64,{TINY_PNG_B64}")
}

fn button(title: &str, action_id: &str) -> SlackButton {
    SlackButton {
        title: title.to_owned(),
        action_id: action_id.to_owned(),
        value: None,
        url: None,
        style: None,
    }
}

fn section(text: &str) -> Value {
    json!({ "type": "section", "text": { "type": "mrkdwn", "text": text } })
}

fn no_uploads() -> HashMap<String, String> {
    HashMap::new()
}

fn uploaded_png() -> HashMap<String, String> {
    HashMap::from([(TINY_PNG_B64.to_owned(), "F_PNG".to_owned())])
}

fn dividers(count: usize) -> Vec<SlackBlockInput> {
    (0..count).map(|_| SlackBlockInput::Divider).collect()
}

/// A line that fills most of a section.
const LINE: usize = SLACK_SECTION_TEXT_MAX_LENGTH - 10;

/// What Node keeps of such a line in the section that ends with the 51-unit note.
const BEFORE_THE_NOTE: usize = 2_949;

fn run(c: char, count: usize) -> String {
    c.to_string().repeat(count)
}

/// A section a cut ends: `text`, then the note.
fn noted(text: &str) -> Value {
    section(&format!("{text}{SLACK_TRUNCATED_SECTION_NOTE}"))
}

/// A paragraph of a [`LINE`] of each character, with a blank line between them.
fn paragraphs(chars: &str) -> String {
    chars
        .chars()
        .map(|c| run(c, LINE))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The sections of `paragraphs(chars)` when the last of them is cut for the note.
fn sections_cut_at(chars: &str) -> Vec<Value> {
    let mut sections: Vec<Value> = chars.chars().map(|c| section(&run(c, LINE))).collect();
    if let Some(last) = sections.pop() {
        let c = last["text"]["text"]
            .as_str()
            .and_then(|text| text.chars().next())
            .unwrap_or_default();
        sections.push(noted(&run(c, BEFORE_THE_NOTE)));
    }
    sections
}

#[test]
fn image_block_with_alt_text_carries_it_as_alt_text_and_title() {
    assert_eq!(
        slack_image_block("F1", "Latency graph"),
        json!({
            "type": "image",
            "slack_file": { "id": "F1" },
            "alt_text": "Latency graph",
            "title": { "type": "plain_text", "text": "Latency graph" }
        })
    );
}

#[test]
fn image_block_without_alt_text_says_image_and_has_no_title() {
    assert_eq!(
        slack_image_block("F2", ""),
        json!({ "type": "image", "slack_file": { "id": "F2" }, "alt_text": "Image" })
    );
}

#[test]
fn image_block_cuts_alt_text_at_2000_utf16_units_like_js_slice() {
    let long = "a".repeat(2_500);
    let block = slack_image_block("F3", &long);
    assert_eq!(block["alt_text"], json!("a".repeat(2_000)));
    assert_eq!(block["title"]["text"], json!("a".repeat(2_000)));

    // An emoji is two UTF-16 units: 1,500 of them are 3,000 units, cut to 1,000
    // emoji, never half of one.
    let emoji = "😀".repeat(1_500);
    let block = slack_image_block("F4", &emoji);
    assert_eq!(block["alt_text"], json!("😀".repeat(1_000)));
}

#[test]
fn message_stops_at_slack_block_limit() {
    let built = build_slack_blocks(&dividers(60), &no_uploads(), false);
    assert_eq!(built.blocks.len(), SLACK_MAX_BLOCKS_PER_MESSAGE);
    assert_eq!(
        built.blocks_without_images.len(),
        SLACK_MAX_BLOCKS_PER_MESSAGE
    );
}

#[test]
fn empty_context_and_empty_button_list_add_no_block() {
    let built = build_slack_blocks(
        &[
            SlackBlockInput::Context(Vec::new()),
            SlackBlockInput::Buttons(Vec::new()),
            SlackBlockInput::Divider,
        ],
        &no_uploads(),
        false,
    );
    assert_eq!(built.blocks, vec![json!({ "type": "divider" })]);
}

#[test]
fn context_keeps_at_most_ten_elements() -> TestResult {
    let items: Vec<String> = (0..12).map(|i| format!("line {i}")).collect();
    let built = build_slack_blocks(&[SlackBlockInput::Context(items)], &no_uploads(), false);
    let elements = built.blocks[0]["elements"]
        .as_array()
        .ok_or("context elements")?;
    assert_eq!(elements.len(), 10);
    assert_eq!(elements[9], json!({ "type": "mrkdwn", "text": "line 9" }));
    Ok(())
}

#[test]
fn up_to_five_buttons_stay_inline_without_an_overflow_menu() -> TestResult {
    let buttons: Vec<SlackButton> = (0..5)
        .map(|i| button(&format!("B{i}"), &format!("act_{i}")))
        .collect();
    let built = build_slack_blocks(&[SlackBlockInput::Buttons(buttons)], &no_uploads(), false);
    let elements = built.blocks[0]["elements"]
        .as_array()
        .ok_or("actions elements")?;
    assert_eq!(elements.len(), 5);
    assert!(elements.iter().all(|e| e["type"] == "button"));
    assert_eq!(
        elements[0],
        json!({
            "type": "button",
            "text": { "type": "plain_text", "text": "B0", "emoji": true },
            "action_id": "act_0"
        })
    );
    Ok(())
}

#[test]
fn button_with_empty_value_is_sent_without_one() {
    // Slack refuses a whole message for a button whose value is empty
    // (Node `SlackUtil.getButtonBlock` sends `value: value || undefined`).
    let mut empty = button("Declare incident", "declare");
    empty.value = Some(String::new());
    let mut valued = button("Acknowledge", "ack");
    valued.value = Some("inc-1".to_owned());
    let built = build_slack_blocks(
        &[SlackBlockInput::Buttons(vec![empty, valued])],
        &no_uploads(),
        false,
    );
    assert!(built.blocks[0]["elements"][0].get("value").is_none());
    assert_eq!(built.blocks[0]["elements"][1]["value"], json!("inc-1"));
}

#[test]
fn button_keeps_url_and_only_primary_or_danger_style() {
    let mut link = button("Open", "open");
    link.url = Some("https://oneuptime.local/incidents/1".to_owned());
    link.style = Some("danger".to_owned());
    let mut odd_style = button("Other", "other");
    odd_style.style = Some("secondary".to_owned());
    let built = build_slack_blocks(
        &[SlackBlockInput::Buttons(vec![link, odd_style])],
        &no_uploads(),
        false,
    );
    let elements = &built.blocks[0]["elements"];
    assert_eq!(
        elements[0]["url"],
        json!("https://oneuptime.local/incidents/1")
    );
    assert_eq!(elements[0]["style"], json!("danger"));
    assert!(elements[1].get("style").is_none());
}

#[test]
fn more_than_five_buttons_put_the_rest_in_an_overflow_menu() -> TestResult {
    let mut buttons: Vec<SlackButton> = (0..6)
        .map(|i| button(&format!("B{i}"), &format!("act_{i}")))
        .collect();
    buttons[4].url = Some("https://oneuptime.local/more".to_owned());
    buttons[5].value = Some("v5".to_owned());
    let built = build_slack_blocks(&[SlackBlockInput::Buttons(buttons)], &no_uploads(), false);
    let elements = built.blocks[0]["elements"]
        .as_array()
        .ok_or("actions elements")?;
    assert_eq!(elements.len(), 5);
    assert_eq!(
        elements[4],
        json!({
            "type": "overflow",
            "action_id": "MoreActions",
            "options": [
                {
                    "text": { "type": "plain_text", "text": "B4", "emoji": true },
                    "value": "act_4:",
                    "url": "https://oneuptime.local/more"
                },
                {
                    "text": { "type": "plain_text", "text": "B5", "emoji": true },
                    "value": "act_5:v5"
                }
            ]
        })
    );
    Ok(())
}

#[test]
fn image_input_is_an_image_block_and_its_alt_text_without_images() {
    let built = build_slack_blocks(
        &[
            SlackBlockInput::Image {
                file_id: "F9".to_owned(),
                alt_text: "  CPU graph  ".to_owned(),
            },
            SlackBlockInput::Image {
                file_id: "F10".to_owned(),
                alt_text: "   ".to_owned(),
            },
        ],
        &no_uploads(),
        false,
    );
    assert_eq!(built.blocks[0]["slack_file"]["id"], json!("F9"));
    assert_eq!(built.blocks[1]["slack_file"]["id"], json!("F10"));
    assert_eq!(
        built.blocks_without_images,
        vec![section("CPU graph"), section("[image]")]
    );
}

#[test]
fn uploaded_standalone_image_is_shown_and_its_alt_text_kept_for_the_fallback() {
    let markdown = format!("Before\n\n![chart]({})\n\nAfter", png_uri());
    let built = build_slack_blocks(
        &[SlackBlockInput::Markdown(markdown)],
        &uploaded_png(),
        false,
    );
    assert_eq!(built.blocks.len(), 3);
    assert_eq!(built.blocks[0], section("Before"));
    assert_eq!(built.blocks[1]["type"], json!("image"));
    assert_eq!(built.blocks[1]["slack_file"]["id"], json!("F_PNG"));
    assert_eq!(built.blocks[2], section("After"));
    assert_eq!(
        built.blocks_without_images,
        vec![section("Before"), section("chart"), section("After")]
    );
}

#[test]
fn uploaded_inline_image_adds_no_fallback_section_as_the_text_names_it() {
    // An image inside a line of text leaves its alt text in that line, so the
    // image-free blocks need nothing more for it.
    let markdown = format!("CPU is up ![spike]({}) since noon", png_uri());
    let built = build_slack_blocks(
        &[SlackBlockInput::Markdown(markdown)],
        &uploaded_png(),
        false,
    );
    assert_eq!(built.blocks.len(), 2);
    assert_eq!(built.blocks[0], section("CPU is up spike since noon"));
    assert_eq!(built.blocks[1]["slack_file"]["id"], json!("F_PNG"));
    assert_eq!(
        built.blocks_without_images,
        vec![section("CPU is up spike since noon")]
    );
}

/// Two links that name their address, and the lines with the addresses.
const NAMED_LINKS: &str = "Follow [the runbook][1] and page [Ops][].\n\n\
     [1]: https://example.com/runbook\n[ops]: https://example.com/ops";

/// The same as Slack takes them.
const LINKS: &str =
    "Follow <https://example.com/runbook|the runbook> and page <https://example.com/ops|Ops>.";

#[test]
fn a_link_that_names_its_address_is_a_link() {
    let markdown = SlackBlockInput::Markdown(NAMED_LINKS.to_owned());
    let built = build_slack_blocks(&[markdown], &no_uploads(), false);
    assert_eq!(built.blocks, vec![section(LINKS)]);
    assert_eq!(markdown_to_webhook_text(NAMED_LINKS), LINKS);
}

#[test]
fn a_picture_leaves_the_links_around_it_their_addresses() {
    let markdown = format!("See [Ops].\n\n![shot]({})\n\n{NAMED_LINKS}", png_uri());
    let built = build_slack_blocks(
        &[SlackBlockInput::Markdown(markdown)],
        &uploaded_png(),
        false,
    );
    let before = section("See <https://example.com/ops|Ops>.");
    let shot = slack_image_block("F_PNG", "shot");
    assert_eq!(built.blocks, vec![before.clone(), shot, section(LINKS)]);
    assert_eq!(
        built.blocks_without_images,
        vec![before, section("shot"), section(LINKS)]
    );
}

#[test]
fn image_that_was_not_uploaded_is_its_alt_text_or_nothing_more() {
    let standalone = format!("![chart]({})", png_uri());
    let inline = format!("CPU is up ![spike]({}) since noon", png_uri());
    let built = build_slack_blocks(
        &[
            SlackBlockInput::Markdown(standalone),
            SlackBlockInput::Markdown(inline),
        ],
        &no_uploads(),
        false,
    );
    let expected = vec![section("chart"), section("CPU is up spike since noon")];
    assert_eq!(built.blocks, expected);
    assert_eq!(built.blocks_without_images, expected);
}

#[test]
fn markdown_pieces_stop_once_the_message_is_full() {
    let mut inputs = dividers(SLACK_MAX_BLOCKS_PER_MESSAGE - 1);
    inputs.push(SlackBlockInput::Markdown(format!(
        "First\n\n![chart]({})\n\nLast",
        png_uri()
    )));
    let built = build_slack_blocks(&inputs, &uploaded_png(), false);
    assert_eq!(built.blocks.len(), SLACK_MAX_BLOCKS_PER_MESSAGE);
    assert_eq!(built.blocks.last(), Some(&section("First")));
}

#[test]
fn long_markdown_in_a_full_message_is_one_section_ending_with_the_note() {
    let long = format!("{}\n{}", run('a', LINE), run('b', LINE));
    let unbounded = build_slack_blocks(
        &[SlackBlockInput::Markdown(long.clone())],
        &no_uploads(),
        false,
    );
    assert_eq!(
        unbounded.blocks,
        vec![section(&run('a', LINE)), section(&run('b', LINE))]
    );

    let mut inputs = dividers(SLACK_MAX_BLOCKS_PER_MESSAGE - 1);
    inputs.push(SlackBlockInput::Markdown(long));
    let built = build_slack_blocks(&inputs, &no_uploads(), false);
    assert_eq!(built.blocks.len(), SLACK_MAX_BLOCKS_PER_MESSAGE);
    assert_eq!(
        built.blocks.last(),
        Some(&noted(&run('a', BEFORE_THE_NOTE)))
    );
}

#[test]
fn markdown_past_ten_sections_ends_its_tenth_with_the_note() {
    // Node cuts the text to one section more than it may take, splits it, and only
    // then puts the note on the last section kept, cut to make room for it.
    let built = build_slack_blocks(
        &[SlackBlockInput::Markdown(paragraphs("abcdefghijkl"))],
        &no_uploads(),
        false,
    );
    assert_eq!(built.blocks, sections_cut_at("abcdefghij"));
    assert_eq!(built.blocks_without_images, built.blocks);
}

#[test]
fn markdown_cut_short_ends_with_the_note_though_what_is_left_fits() {
    let sparse = format!("{}{}{}", run('A', 100), run('\n', 40_000), run('B', 100));
    let built = build_slack_blocks(&[SlackBlockInput::Markdown(sparse)], &no_uploads(), false);
    assert_eq!(built.blocks, vec![noted(&run('A', 100))]);
}

#[test]
fn a_table_with_more_rows_than_a_message_shows_ends_with_the_note() {
    let header = "h".repeat(2_900);
    let table = format!("| {header} |\n| - |\n{}", "| a |\n".repeat(5_000));
    let inputs = [SlackBlockInput::Markdown(table.clone())];
    let blocks = build_slack_blocks(&inputs, &no_uploads(), false).blocks;
    let row = |number: usize| format!("_{number}._\n*{header}:* a");
    let mut expected: Vec<Value> = (1..=9).map(|number| section(&row(number))).collect();
    expected.push(noted(&row(10)));
    assert_eq!(blocks, expected);

    let text = markdown_to_webhook_text(&table);
    assert!(text.len() < 200_000, "{}", text.len());
    assert!(text.ends_with(SLACK_TRUNCATED_SECTION_NOTE));
}

#[test]
fn a_block_after_long_markdown_keeps_its_place_in_a_full_message() {
    let mut inputs = dividers(47);
    inputs.push(SlackBlockInput::Markdown(paragraphs("xxx")));
    inputs.push(SlackBlockInput::Buttons(vec![button("Acknowledge", "ack")]));
    let built = build_slack_blocks(&inputs, &no_uploads(), false);
    assert_eq!(built.blocks.len(), SLACK_MAX_BLOCKS_PER_MESSAGE);
    assert_eq!(built.blocks[47..49], sections_cut_at("xx")[..]);
    assert_eq!(built.blocks[49]["type"], json!("actions"));
}

#[test]
fn spare_blocks_go_to_markdown_in_message_order() {
    let mut inputs = dividers(46);
    inputs.push(SlackBlockInput::Markdown(paragraphs("xxx")));
    inputs.push(SlackBlockInput::Markdown(paragraphs("yyy")));
    let built = build_slack_blocks(&inputs, &no_uploads(), false);
    let mut expected: Vec<Value> = (0..3).map(|_| section(&run('x', LINE))).collect();
    expected.extend(sections_cut_at("y"));
    assert_eq!(built.blocks[46..], expected[..]);
}

#[test]
fn pieces_of_markdown_split_around_an_image_share_its_ten_sections() {
    let markdown = format!(
        "{}\n\n![chart]({})\n\n{}",
        paragraphs("abcdefghijkl"),
        png_uri(),
        paragraphs("zz")
    );
    let built = build_slack_blocks(
        &[SlackBlockInput::Markdown(markdown)],
        &uploaded_png(),
        false,
    );
    let first = sections_cut_at("abcdefghij");
    let last = sections_cut_at("z");
    assert_eq!(built.blocks.len(), 12);
    assert_eq!(built.blocks[..10], first[..]);
    assert_eq!(built.blocks[10]["slack_file"]["id"], json!("F_PNG"));
    assert_eq!(built.blocks[11..], last[..]);
    // Without images the image is its alt text: Markdown of its own, which takes
    // none of the sections the text around it shares.
    let mut without_images = first;
    without_images.push(section("chart"));
    without_images.extend(last);
    assert_eq!(built.blocks_without_images, without_images);
}

#[test]
fn the_message_without_images_shares_out_the_blocks_its_images_leave() {
    // An image in a line leaves its alt text in the line, so without images it is
    // no block at all, and the text before it may have that block for a section.
    let mut inputs = dividers(47);
    inputs.push(SlackBlockInput::Markdown(format!(
        "{}\n\nCPU is up ![spike]({}) since noon",
        paragraphs("xxx"),
        png_uri()
    )));
    let built = build_slack_blocks(&inputs, &uploaded_png(), false);
    assert_eq!(built.blocks.len(), SLACK_MAX_BLOCKS_PER_MESSAGE);
    assert_eq!(built.blocks[47..49], sections_cut_at("xx")[..]);
    assert_eq!(built.blocks[49]["slack_file"]["id"], json!("F_PNG"));
    assert_eq!(
        built.blocks_without_images[47..],
        sections_cut_at("xxx")[..]
    );
}

#[test]
fn what_one_message_cannot_hold_goes_out_in_the_next() {
    let picture = || SlackBlockInput::Image {
        file_id: "F_PNG".to_owned(),
        alt_text: "chart".to_owned(),
    };
    let mut inputs = dividers(49);
    inputs.push(picture());
    let one = build_slack_blocks(&inputs, &uploaded_png(), false);
    assert_eq!(slack_messages(&inputs, &uploaded_png()), (one, Vec::new()));

    inputs.extend(dividers(51));
    inputs.push(picture());
    let (first, others) = slack_messages(&inputs, &uploaded_png());
    let messages: Vec<_> = std::iter::once(first).chain(others).collect();
    let sizes: Vec<usize> = messages.iter().map(|it| it.blocks.len()).collect();
    assert_eq!(sizes, [50, 50, 2]);
    let blocks: Vec<Value> = messages.iter().flat_map(|it| it.blocks.clone()).collect();
    let all = slack_blocks_of_long_message(&inputs, &uploaded_png());
    assert_eq!(blocks, all);

    // Where Slack does not show a picture, its name is in its place.
    let name = json!({ "type": "section", "text": { "type": "plain_text", "text": "chart" } });
    let shown = slack_image_block("F_PNG", "chart");
    for message in messages {
        let named = message.blocks.iter().map(|block| {
            if *block == shown {
                name.clone()
            } else {
                block.clone()
            }
        });
        assert_eq!(message.blocks_without_images, named.collect::<Vec<_>>());
    }
}

#[test]
fn incoming_webhook_url_must_be_https_hooks_slack_com_services() {
    assert!(is_valid_slack_incoming_webhook_url(
        " https://hooks.slack.com/services/T0/B0/X "
    ));
    for refused in [
        "not a url",
        "https://hooks.slack.com:8443/services/T0/B0/X",
        "https://user:pw@hooks.slack.com/services/T0/B0/X",
        "https://hooks.slack.com/workflows/T0/B0/X",
        "https://hooks.slack.com.evil.example/services/T0/B0/X",
    ] {
        assert!(!is_valid_slack_incoming_webhook_url(refused), "{refused}");
    }
}

#[test]
fn upload_url_must_be_https_on_slack_com() {
    assert!(is_valid_slack_upload_url("https://slack.com/upload/v1/x"));
    assert!(is_valid_slack_upload_url(
        "https://files.slack.com/upload/v1/x"
    ));
    for refused in [
        "::not a url::",
        "http://files.slack.com/upload/v1/x",
        "https://user:pw@files.slack.com/upload/v1/x",
        "https://evilslack.com/upload/v1/x",
        "https://files.slack.com.evil.example/upload/v1/x",
    ] {
        assert!(!is_valid_slack_upload_url(refused), "{refused}");
    }
}
