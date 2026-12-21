use super::*;

#[test]
fn a_card_draws_titles_and_markdown_and_no_divider() {
    let card = teams_card_of(&[
        PostBlock::Header("Incident Summary".to_string()),
        PostBlock::Markdown("**Total:** 2".to_string()),
        PostBlock::Divider,
        PostBlock::Markdown("_Sent_".to_string()),
    ]);
    assert_eq!(
        card["body"],
        json!([
            { "type": "TextBlock", "text": "Incident Summary", "size": "Large", "weight": "Bolder" },
            { "type": "TextBlock", "text": "**Total:** 2", "wrap": true, "markdown": true },
            { "type": "TextBlock", "text": "_Sent_", "wrap": true, "markdown": true }
        ])
    );
    assert_eq!(card["version"], json!("1.5"));
    assert_eq!(card["actions"], json!([]));
}

#[test]
fn a_button_that_opens_a_page_is_a_cards_action_and_a_link_in_markdown() {
    let button = PostBlock::LinkButton {
        title: "Open Costs".to_string(),
        action_id: "open-cloud-costs".to_string(),
        url: "https://oneuptime.example.com/costs".to_string(),
    };
    let blocks = [PostBlock::Header("Costs".to_string()), button];
    let card = teams_card_of(&blocks);
    assert_eq!(card["body"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        card["actions"],
        json!([{
            "type": "Action.OpenUrl",
            "title": "Open Costs",
            "url": "https://oneuptime.example.com/costs",
            "style": "positive"
        }])
    );
    assert_eq!(
        markdown_of(&blocks),
        "#### Costs\n\n[Open Costs](https://oneuptime.example.com/costs)"
    );
}

#[test]
fn a_post_is_one_markdown_text_for_mattermost() {
    assert_eq!(
        markdown_of(&[
            PostBlock::Header("Summary".to_string()),
            PostBlock::Markdown("**Total:** 2".to_string()),
            PostBlock::Divider,
        ]),
        "#### Summary\n\n**Total:** 2\n\n---"
    );
}

#[test]
fn a_channel_the_connection_keeps_is_used_unless_it_is_another_workspaces() {
    let misc = json!({
        "channelCache": { "ops": { "id": "C1", "name": "ops", "teamId": "T1" } }
    });
    let kept =
        |team: Option<&str>| cached_slack_channel(&misc, "ops", team).map(|channel| channel.id);
    assert_eq!(kept(None).as_deref(), Some("C1"));
    assert_eq!(kept(Some("T1")).as_deref(), Some("C1"));
    assert_eq!(kept(Some("T2")), None);
    assert_eq!(cached_slack_channel(&misc, "dev", None), None);
}

#[test]
fn teams_card_with_inline_image_drops_inter_paragraph_blank_lines_before_image() {
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let card = teams_card(
        &[PostBlock::Markdown(format!(
            "Before\n\n![chart]({png})\n\nAfter"
        ))],
        &[],
        true,
    );
    assert_eq!(
        card["body"],
        json!([
            { "type": "TextBlock", "text": "Before", "wrap": true, "markdown": true },
            { "type": "Image", "url": png, "altText": "chart", "msTeams": { "allowExpand": true } },
            { "type": "TextBlock", "text": "After", "wrap": true, "markdown": true }
        ])
    );
}
