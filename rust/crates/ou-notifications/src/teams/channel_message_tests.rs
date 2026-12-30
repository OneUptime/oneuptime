use super::*;

#[test]
fn a_channels_messages_are_read_as_text() -> Result<(), Box<dyn std::error::Error>> {
    let page = json!({ "value": [
        { "messageType": "message", "createdDateTime": "2026-03-05T05:20:00Z",
          "from": { "user": { "id": "u1", "displayName": "Priya" } },
          "body": { "content": "<div title=\"a > b\">Pool at <b>100%</b><!-- <x> --></div> &lt;3" } },
        { "messageType": "systemEventMessage", "createdDateTime": "2026-03-05T05:21:00Z",
          "body": { "content": "<systemEventMessage/>" } },
        { "messageType": "message", "createdDateTime": "2026-03-05T05:22:00Z", "body": { "content": "<p></p>" } },
        { "messageType": "message", "createdDateTime": "2026-03-04T05:20:00Z", "body": { "content": "Before it" } },
        { "messageType": "message", "createdDateTime": "2026-03-05T05:23:00Z",
          "from": { "application": { "displayName": "OneUptime" } }, "body": { "content": "cut <script" } },
    ] });
    let oldest = DateTime::parse_from_rfc3339("2026-03-05T00:00:00Z")?.with_timezone(&Utc);
    let read: Vec<(String, Option<String>)> = teams_channel_messages(&page, Some(oldest))
        .into_iter()
        .map(|message| (message.text, message.username))
        .collect();
    assert_eq!(
        read,
        vec![
            ("Pool at 100% &lt;3".to_owned(), Some("Priya".to_owned())),
            ("cut".to_owned(), None),
        ]
    );
    Ok(())
}
