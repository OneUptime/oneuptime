//! Messages in Slack that a 📌, a 📣 or Slack's own Pin saves as notes (#16943): which record
//! each is about, what the note says and whose it is, and what is said about it where.

use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::chat_pages_pg::{moment, until, Chat, OPS, SERVER, WRITTEN};
use crate::on_call_world::{run_sql, OnCallWorld, TestResult, ADA, BOB, EVE, PROJECT};
use crate::slack_commands_pg::{buttons, channel_of_record};
use crate::slack_record_forms_pg::Record;

/// The channel the tests' incident was opened with.
const CHANNEL: &str = "C0INC1";

/// The messages of a channel, or of a thread in it, as Slack gives those that were posted in the
/// time that is `asked_for`, the newest first.
pub(crate) fn messages(slack: &[(String, Value)], method: &str, asked_for: &Value) -> Value {
    let time = |bound: &str, otherwise: &'static str| {
        let time = asked_for[bound].as_str().unwrap_or(otherwise);
        time.to_string()
    };
    let asked_for_time = time("oldest", "0")..=time("latest", "9");
    let mut messages: Vec<Value> = Vec::new();
    for (index, (kind, message)) in slack.iter().enumerate() {
        // A reply is only in its thread, not in the channel's history.
        let is_there = method == "conversations.replies" || message["thread_ts"].is_null();
        if kind == WRITTEN && is_there && message["channel"] == asked_for["channel"] {
            let ts = moment(index);
            if asked_for_time.contains(&ts) {
                let mut message = message.clone();
                message["ts"] = json!(ts);
                messages.push(message);
            }
        }
    }
    messages.reverse();
    let limit = asked_for["limit"].as_str().and_then(|n| n.parse().ok());
    messages.truncate(limit.unwrap_or(100));
    if messages.is_empty() && method == "conversations.replies" {
        return json!({ "ok": false, "error": "thread_not_found" });
    }
    json!({ "ok": true, "messages": messages })
}

/// A note that was saved from a message.
#[derive(Debug, Clone, PartialEq)]
struct Saved {
    note: String,
    by: Option<Uuid>,
    /// Which message it is.
    message: Option<String>,
    /// Who wrote that and when.
    from: Option<Value>,
}

/// The columns of a [`Saved`], in its order.
type SavedRow = (String, Option<Uuid>, Option<String>, Option<Value>);

impl OnCallWorld {
    /// Has a record's updates posted in these channels.
    async fn posts_in(&self, record: Record, channels: &[&str]) -> TestResult {
        let channels: Vec<Value> = channels.iter().map(|id| channel_of_record(id)).collect();
        let (name, id) = (record.name, record.id);
        let sql = format!(
            r#"UPDATE "{name}" SET "postUpdatesToWorkspaceChannels" = '{}' WHERE "_id" = '{id}'"#,
            json!(channels)
        );
        run_sql(&self.pool, sql).await
    }

    /// A record's notes of a kind, once there are as many.
    async fn saved(&self, record: Record, kind: &str, count: usize) -> TestResult<Vec<Saved>> {
        let (name, column) = (record.name, record.column);
        until(&format!("{count} notes in {name}{kind}Note"), || async {
            let notes = format!(
                r#"SELECT "note", "createdByUserId", "postedFromSlackMessageId",
                       "savedFromChatMessage"
                   FROM "{name}{kind}Note" WHERE "{column}" = $1 ORDER BY "createdAt""#
            );
            let notes = sqlx::query_as(sqlx::AssertSqlSafe(notes)).bind(record.id);
            let notes: Vec<SavedRow> = notes.fetch_all(&self.pool).await?;
            let notes = notes.into_iter().map(|(note, by, message, from)| Saved {
                note,
                by,
                message,
                from,
            });
            let notes: Vec<Saved> = notes.collect();
            Ok((notes.len() >= count).then_some(notes))
        })
        .await
    }
}

impl Chat {
    /// Somebody writes in a channel, or answers in the thread under `thread`. The message's `ts`.
    fn writes(&self, channel: &str, account: &str, text: &str, thread: Option<&str>) -> String {
        self.slack.shows(json!({
            "channel": channel, "user": account, "text": text, "thread_ts": thread,
        }))
    }

    /// `account` reacts with `emoji` to the message at `ts`.
    async fn reacts(&self, account: &str, emoji: &str, channel: &str, ts: &str) -> TestResult {
        self.event(&json!({
            "type": "reaction_added", "user": account, "reaction": emoji,
            "item": { "type": "message", "channel": channel, "ts": ts },
        }))
        .await
    }

    /// What the app said in the thread under `ts`, once there is as much, with everything
    /// behind the requests done.
    async fn said_under(&self, ts: &str, count: usize) -> TestResult<Vec<String>> {
        let under = || {
            let posted = self.slack.sent("chat.postMessage").into_iter();
            let under = posted.filter(|message| message["thread_ts"] == ts);
            let texts = under.filter_map(|message| message["text"].as_str().map(str::to_string));
            texts.collect::<Vec<_>>()
        };
        until(&format!("{count} said under {ts}"), || async {
            Ok((under().len() >= count).then_some(()))
        })
        .await?;
        self.on_call.settle().await;
        Ok(under())
    }
}

/// The link to an incident, as Slack is sent it.
fn link_to(incident: Record) -> String {
    let id = incident.id;
    format!("<{SERVER}/dashboard/{PROJECT}/incidents/{id}|Incident #1>")
}

/// A 📌 saves a message as a private note and a 📣 as a public one, as it reads in Slack: its
/// formatting, its links and its code, and people and channels by their names, whether somebody
/// typed it or an app sent its text. The note is of whoever reacted, and knows who wrote the
/// message and when. It is confirmed under the message.
#[tokio::test]
async fn a_message_is_saved_as_it_reads_in_slack() -> TestResult {
    const READS: &str = "**Rolled back** with @cat in #payments: `kubectl rollout undo`, \
        p99 \\< 1s \\& *holding*, see [the graph](https://grafana.example.com/d/7)";
    let text = "*Rolled back* with <@U0CAT> in <#C0PAYMENTS>: `kubectl rollout undo`, \
        p99 &lt; 1s &amp; _holding_, see <https://grafana.example.com/d/7|the graph>";
    let typed = json!([{ "type": "rich_text", "elements": [{
        "type": "rich_text_section",
        "elements": [
            { "type": "text", "text": "Rolled back", "style": { "bold": true } },
            { "type": "text", "text": " with " },
            { "type": "user", "user_id": "U0CAT" },
            { "type": "text", "text": " in " },
            { "type": "channel", "channel_id": "C0PAYMENTS" },
            { "type": "text", "text": ": " },
            { "type": "text", "text": "kubectl rollout undo", "style": { "code": true } },
            { "type": "text", "text": ", p99 < 1s & " },
            { "type": "text", "text": "holding", "style": { "italic": true } },
            { "type": "text", "text": ", see " },
            { "type": "link", "url": "https://grafana.example.com/d/7", "text": "the graph" },
        ],
    }] }]);
    let chat = or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let [incident, ..] = w.one_of_each().await?;
    w.posts_in(incident, &[CHANNEL]).await?;

    let link = link_to(incident);
    let private = format!("✅ Saved as a *private note* on {link}.");
    let public = format!("✅ Saved as a *public note* on {link}. It is shown on the status page.");
    for (count, blocks) in [(1, typed), (2, Value::Null)] {
        for (emoji, account, person, kind, confirmed) in [
            ("pushpin", "U0ADA", ADA, "Internal", &private),
            ("mega", "U0BOB", BOB, "Public", &public),
        ] {
            let ts = chat.slack.shows(json!({
                "channel": CHANNEL, "user": "U0CAT", "text": text, "blocks": blocks,
            }));
            chat.reacts(account, emoji, CHANNEL, &ts).await?;
            let saved = w.saved(incident, kind, count).await?;
            assert_eq!(
                saved.last(),
                Some(&Saved {
                    note: READS.to_string(),
                    by: Some(person),
                    message: Some(format!("{CHANNEL}:{ts}")),
                    from: Some(json!({
                        "workspaceType": "Slack", "authorName": "cat",
                        "postedAt": "2023-11-14T22:13:20.000Z",
                    })),
                })
            );
            assert_eq!(chat.said_under(&ts, 1).await?, [confirmed.as_str()]);
        }
    }
    chat.is_quiet().await;
    Ok(())
}

/// Every kind of record takes private notes from its channel, and an incident and a maintenance
/// event public ones: a 📣 on a message about any other saves nothing.
#[tokio::test]
async fn every_kind_of_record_takes_notes_from_its_channel() -> TestResult {
    let chat = or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    for (index, record) in w.one_of_each().await?.into_iter().enumerate() {
        let name = record.name;
        let channel = format!("C0RECORD{index}");
        w.posts_in(record, &[&channel]).await?;
        let ts = chat.writes(&channel, "U0BOB", &format!("Look at the {name}"), None);
        chat.reacts("U0ADA", "round_pushpin", &channel, &ts).await?;
        let saved = &w.saved(record, "Internal", 1).await?[0];
        assert_eq!(saved.note, format!("Look at the {name}"));
        // Bob's account is connected: he is known by his name in OneUptime.
        let from = json!({
            "workspaceType": "Slack", "authorName": "Bob Kahn", "authorUserId": BOB,
            "postedAt": "2023-11-14T22:13:20.000Z",
        });
        assert_eq!((saved.by, &saved.from), (Some(ADA), &Some(from)), "{name}");
        let confirmed = chat.said_under(&ts, 1).await?;
        assert!(
            confirmed[0].starts_with("✅ Saved as a *private note* on <"),
            "{name}"
        );

        chat.reacts("U0ADA", "loudspeaker", &channel, &ts).await?;
        if matches!(name, "Incident" | "ScheduledMaintenance") {
            let saved = &w.saved(record, "Public", 1).await?[0];
            assert_eq!(saved.note, format!("Look at the {name}"));
            assert_eq!(chat.said_under(&ts, 2).await?.len(), 2, "{name}");
        } else {
            assert_eq!(chat.said_under(&ts, 1).await?.len(), 1, "{name}");
        }
    }
    assert_eq!(w.count("IncidentEpisodePublicNote").await?, 0);
    chat.is_quiet().await;
    Ok(())
}

/// In a channel where many records are announced, a message is about the one it announces or is
/// said under the announcement of, and any other about the one OneUptime wrote about last. In a
/// channel OneUptime never wrote in, a message is about nothing, and nobody is told anything.
#[tokio::test]
async fn a_message_in_a_shared_channel_is_about_the_record_it_is_said_under() -> TestResult {
    let chat = or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let [incident, alert, episode, ..] = w.one_of_each().await?;
    let announced = chat.writes(OPS, "U0BOT", "🚨 Checkout is down", None);
    run_sql(
        &w.pool,
        format!(
            r#"INSERT INTO "WorkspaceLiveMessage" ("version", "projectId", "workspaceType",
                   "channelId", "destinationType", "messageId", "messageKey", "messageData")
               VALUES (1, '{PROJECT}', 'Slack', '{OPS}', 'Channel', '{announced}',
                   'RecordAnnouncement:incident:{}', '{{}}')"#,
            incident.id
        ),
    )
    .await?;
    let posted = chat.writes(OPS, "U0BOT", "An alert was created", None);
    for (record, ts) in [(alert, posted.as_str()), (episode, "1700000099.000000")] {
        let (column, id) = (record.column, record.id);
        let logged = format!(
            r#"INSERT INTO "WorkspaceNotificationLog" ("version", "projectId", "workspaceType",
                   "channelId", "status", "threadId", "{column}")
               VALUES (1, '{PROJECT}', 'Slack', '{OPS}', 'Success', '{ts}', '{id}')"#
        );
        run_sql(&w.pool, logged).await?;
    }
    let under = chat.writes(OPS, "U0BOB", "It is the database", Some(&announced));
    let beside = chat.writes(OPS, "U0BOB", "Lunch is late today", None);
    for (record, count, ts, note) in [
        (incident, 1, &announced, "🚨 Checkout is down"),
        (incident, 2, &under, "It is the database"),
        (alert, 1, &posted, "An alert was created"),
        (episode, 1, &beside, "Lunch is late today"),
    ] {
        chat.reacts("U0ADA", "pushpin", OPS, ts).await?;
        let saved = w.saved(record, "Internal", count).await?;
        assert_eq!(saved.last().map(|saved| saved.note.as_str()), Some(note));
    }

    let elsewhere = chat.writes("C0LUNCH", "U0BOB", "Pizza?", None);
    chat.reacts("U0ADA", "pushpin", "C0LUNCH", &elsewhere)
        .await?;
    chat.reacts("U0ADA", "thumbsup", OPS, &beside).await?;
    chat.is_quiet().await;
    assert_eq!(chat.said_under(&elsewhere, 0).await?.len(), 0);
    assert_eq!(w.count("IncidentInternalNote").await?, 2);
    assert_eq!(w.count("IncidentEpisodeInternalNote").await?, 1);
    Ok(())
}

/// Slack's own Pin saves the message that was pinned, also when it is a reply in a thread, and is
/// confirmed in that thread. One that is gone by then saves nothing.
#[tokio::test]
async fn a_pinned_reply_is_saved_and_confirmed_in_its_thread() -> TestResult {
    let chat = or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let [incident, ..] = w.one_of_each().await?;
    w.posts_in(incident, &[CHANNEL]).await?;
    let first = chat.writes(CHANNEL, "U0BOB", "Checkout times out", None);
    let reply = chat.writes(CHANNEL, "U0BOB", "It was a bad deploy", Some(&first));
    chat.writes(CHANNEL, "U0BOB", "Rolling back", Some(&first));
    chat.writes(CHANNEL, "U0BOB", "Anybody else?", None);
    for ts in ["1700000090.000000", &reply] {
        chat.event(&json!({
            "type": "pin_added", "user": "U0ADA", "channel_id": CHANNEL,
            "item": { "type": "message", "channel": CHANNEL, "message": { "ts": ts } },
        }))
        .await?;
    }
    let confirmed = format!("✅ Saved as a *private note* on {}.", link_to(incident));
    assert_eq!(chat.said_under(&first, 1).await?, [confirmed]);
    let saved = w.saved(incident, "Internal", 1).await?;
    let saved: Vec<_> = saved.iter().map(|saved| saved.note.as_str()).collect();
    assert_eq!(saved, ["It was a bad deploy"]);
    chat.is_quiet().await;
    Ok(())
}

/// A message is a note once: nobody who reacts to it later is told anything, whether the
/// Node.js server saved it, this one did while it kept the message's time alone, or somebody
/// else reacts at the same moment.
#[tokio::test]
async fn a_message_is_saved_as_a_note_once() -> TestResult {
    let chat = or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let [incident, ..] = w.one_of_each().await?;
    w.posts_in(incident, &[CHANNEL]).await?;
    let written = |text| chat.writes(CHANNEL, "U0BOB", text, None);
    let (by_node, by_time, now) = (written("one"), written("two"), written("three"));
    for from in [format!("{CHANNEL}:{by_node}"), by_time.clone()] {
        let note = json!({
            "projectId": PROJECT, "incidentId": incident.id, "note": "Saved before",
            "postedFromSlackMessageId": from,
        });
        w.create_row("IncidentInternalNote", note).await?;
    }
    for ts in [&by_node, &by_time] {
        chat.reacts("U0ADA", "pushpin", CHANNEL, ts).await?;
    }
    tokio::try_join!(
        chat.reacts("U0ADA", "pushpin", CHANNEL, &now),
        chat.reacts("U0BOB", "pushpin", CHANNEL, &now),
    )?;
    assert_eq!(chat.said_under(&now, 1).await?.len(), 1);
    chat.reacts("U0BOB", "pushpin", CHANNEL, &now).await?;
    chat.is_quiet().await;
    let saved = w.saved(incident, "Internal", 3).await?;
    let saved: Vec<_> = saved.iter().map(|saved| saved.note.as_str()).collect();
    assert_eq!(saved, ["Saved before", "Saved before", "three"]);
    for ts in [&by_node, &by_time] {
        assert_eq!(chat.said_under(ts, 0).await?.len(), 0);
    }
    Ok(())
}

/// The confirmation of a 📣 says what the status page shows: a note that has to be approved
/// waits for somebody, and on a private incident it is a private note.
#[tokio::test]
async fn a_public_note_that_is_not_shown_says_why() -> TestResult {
    let chat = or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let [incident, ..] = w.one_of_each().await?;
    w.posts_in(incident, &[CHANNEL]).await?;
    let step = json!({
        "projectId": PROJECT, "eventType": "Incident", "name": "Legal",
        "approverUsers": [{ "_id": BOB }], "approverTeams": [],
    });
    w.create_row("PublicNoteApprovalStep", step).await?;
    let is_asked = r#"UPDATE "Project" SET "requireApprovalForIncidentPublicNotes" = TRUE"#;
    run_sql(&w.pool, is_asked.to_string()).await?;
    let link = link_to(incident);

    let held = chat.writes(CHANNEL, "U0BOB", "We are on it", None);
    chat.reacts("U0ADA", "mega", CHANNEL, &held).await?;
    assert_eq!(
        chat.said_under(&held, 1).await?,
        [format!("⏳ Saved as a *public note* on {link} and sent for approval: it is shown on the status page once it is approved. It waits for Legal: Bob Kahn.")]
    );

    let owns = json!({ "projectId": PROJECT, "incidentId": incident.id, "userId": ADA });
    w.create_row("IncidentOwnerUser", owns).await?;
    w.change("Incident", incident.id, json!({ "isPrivate": true }))
        .await?;
    let kept = chat.writes(CHANNEL, "U0BOB", "It was us", None);
    chat.reacts("U0ADA", "mega", CHANNEL, &kept).await?;
    assert_eq!(
        chat.said_under(&kept, 1).await?,
        [format!("✅ Saved as a *private note* on {link}. The incident is private, so public notes cannot be added to it.")]
    );
    assert_eq!(w.saved(incident, "Internal", 1).await?[0].note, "It was us");
    assert_eq!(w.count("IncidentPublicNote").await?, 1);
    chat.is_quiet().await;
    Ok(())
}

/// Whoever's message is not saved is told why, and only they are: their permissions, or a
/// message with nothing that a status page shows.
#[tokio::test]
async fn whoever_reacted_is_told_why_nothing_is_saved() -> TestResult {
    let chat = or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let [incident, ..] = w.one_of_each().await?;
    w.posts_in(incident, &[CHANNEL]).await?;
    let readers = w.team("Readers", &[EVE]).await?;
    let reads = json!({
        "projectId": PROJECT, "teamId": readers, "permission": "Viewer",
        "isBlockPermission": false,
    });
    w.create_row("TeamPermission", reads).await?;
    chat.connect(EVE, "U0EVE").await?;

    let said = chat.writes(CHANNEL, "U0BOB", "Rolling back", None);
    chat.reacts("U0EVE", "pushpin", CHANNEL, &said).await?;
    chat.whispered(1).await?;
    let file = chat.slack.shows(json!({
        "channel": CHANNEL, "user": "U0BOB", "text": "", "files": [{
            "title": "graph.png", "permalink": "https://acme.slack.example/files/F0GRAPH",
        }],
    }));
    chat.reacts("U0ADA", "mega", CHANNEL, &file).await?;
    chat.whispered(2).await?;
    let empty = chat.writes(CHANNEL, "U0BOB", " ", None);
    chat.reacts("U0ADA", "pushpin", CHANNEL, &empty).await?;
    let mut told = chat.whispered(3).await?;
    let refused = told.remove(0);
    // And who may give it, as every refusal in a chat says it.
    assert!(
        refused.starts_with("You do not have permission to add a private note to this incident. ")
            && refused.contains("Create Incident Internal Note"),
        "{refused}"
    );
    assert_eq!(
        told,
        [
            "The message you reacted to has only files or images, which the status page does not show, so it was not saved as a public note.",
            "The message you pinned has no text to save as a note.",
        ]
    );
    let told = chat.slack.sent("chat.postEphemeral");
    let told: Vec<_> = told
        .iter()
        .map(|told| (&told["channel"], &told["user"]))
        .collect();
    let (channel, eve, ada) = (json!(CHANNEL), json!("U0EVE"), json!("U0ADA"));
    assert_eq!(told, [(&channel, &eve), (&channel, &ada), (&channel, &ada)]);

    // A private note keeps the link to the file.
    chat.reacts("U0ADA", "pushpin", CHANNEL, &file).await?;
    let saved = w.saved(incident, "Internal", 1).await?;
    let saved: Vec<_> = saved.iter().map(|saved| saved.note.as_str()).collect();
    assert_eq!(
        saved,
        ["📎 [graph.png](https://acme.slack.example/files/F0GRAPH)"]
    );
    assert_eq!(w.count("IncidentPublicNote").await?, 0);
    Ok(())
}

/// Whoever is not connected is asked to connect their account, where only they see it and once
/// for a message, with a button that saves the message as soon as they have.
#[tokio::test]
async fn somebody_not_connected_is_asked_once_to_connect() -> TestResult {
    let chat = or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let [incident, ..] = w.one_of_each().await?;
    w.posts_in(incident, &[CHANNEL]).await?;
    let said = chat.writes(CHANNEL, "U0BOB", "Rolling back", None);
    chat.reacts("U0FAY", "pushpin", CHANNEL, &said).await?;
    chat.whispered(1).await?;
    chat.reacts("U0FAY", "round_pushpin", CHANNEL, &said)
        .await?;
    assert_eq!(
        chat.whispered(1).await?,
        ["🔗 Connect your Slack account to save the message you pinned as a private note on this incident. It takes one click, and OneUptime saves it for you as soon as you're connected."]
    );
    let asked = &chat.slack.sent("chat.postEphemeral")[0];
    assert_eq!(
        (&asked["channel"], &asked["user"]),
        (&json!(CHANNEL), &json!("U0FAY"))
    );
    assert!(asked["thread_ts"].is_null(), "{asked}");
    let link = buttons(asked)[0]["url"].as_str().unwrap_or_default();
    let settings = format!("{SERVER}/dashboard/{PROJECT}/user-settings/slack-integration?");
    assert!(link.starts_with(&settings), "{link}");
    assert_eq!(w.count("IncidentInternalNote").await?, 0);

    // Another message is asked about on its own.
    let next = chat.writes(CHANNEL, "U0BOB", "Rolled back", None);
    chat.reacts("U0FAY", "mega", CHANNEL, &next).await?;
    let asked = chat.whispered(2).await?;
    let asked = asked.last().map(String::as_str).unwrap_or_default();
    let public = "🔗 Connect your Slack account to save the message you reacted to as a public note on this incident.";
    assert!(asked.starts_with(public), "{asked}");
    Ok(())
}

/// While Incidents is switched off on the server, a message that is pinned in an incident's
/// channel is not saved: whoever pinned it is told so, connected or not.
#[tokio::test]
async fn a_pin_about_a_product_that_is_switched_off_saves_nothing() -> TestResult {
    let chat = or_skip!(Chat::on_a_server_with("monitors", None).await?);
    let w = &chat.on_call;
    let [incident, ..] = w.one_of_each().await?;
    w.posts_in(incident, &[CHANNEL]).await?;
    for (count, account) in [(1, "U0ADA"), (2, "U0FAY")] {
        let message = chat.writes(CHANNEL, "U0BOB", "Rolling back", None);
        chat.reacts(account, "pushpin", CHANNEL, &message).await?;
        let told = chat.whispered(count).await?;
        let told = told.last().map(String::as_str).unwrap_or_default();
        let off = "Incidents is switched off on this server. A server admin can switch";
        assert!(told.starts_with(off), "{account}: {told}");
    }
    assert_eq!(w.count("IncidentInternalNote").await?, 0);
    Ok(())
}
