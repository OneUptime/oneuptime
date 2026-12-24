//! What an anonymous visitor writes in a form is text to whoever reads it (#17014), on
//! PostgreSQL: the record it creates, that record's private notes and the messages after it hold
//! what Node stored, character for character, and nothing in them is fetched, drawn or read as a
//! mention.

use crate::common::{router, TestResult};
use crate::form_ways_in::{FormProject, Target, TestForm, WayIn, WAYS_AND_TARGETS};
use axum::http::StatusCode;
use axum::Router;
use ou_markdown::render_email_markdown;
use ou_notifications::markdown_to_slack_mrkdwn;
use ou_notifications::workspace_bot_posts::{slack_blocks_of, PostBlock};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// What Node's own code answered for one submission and one reply to it (at `9d77202ce4e`).
fn node() -> TestResult<Value> {
    let all: Value = serde_json::from_str(include_str!(
        "../../src/public_form/fixtures/node_form_notes.json"
    ))?;
    Ok(all["submission"].clone())
}

/// Holds that `text` mentions nobody where it is read for mentions, as Slack reads a message.
fn assert_mentions_nobody(text: &str) {
    let slack = markdown_to_slack_mrkdwn(text);
    for mention in ["<!channel>", "<!here>", "<!everyone>", "<@U"] {
        assert!(!text.contains(mention), "{mention} in {text}");
        assert!(!slack.contains(mention), "{mention} in Slack: {slack}");
    }
}

/// Holds that nothing in `markdown` does anything by itself.
fn assert_harmless(markdown: &str) {
    let html = render_email_markdown(markdown);
    assert!(!html.contains("<img"), "a picture is fetched: {markdown}");
    assert!(
        !markdown.contains("```mermaid"),
        "a diagram is drawn: {markdown}"
    );
    assert_mentions_nobody(markdown);
}

/// A form with a question of each kind of text, and two custom fields of `target`.
async fn add_form(project: &FormProject, target: Target) -> TestResult<(TestForm, String, String)> {
    let table = format!("{}CustomField", target.table());
    let of_its_own = Uuid::new_v4();
    let (area, report) = (format!("Area {of_its_own}"), format!("Report {of_its_own}"));
    let area_id = project
        .add(&table, json!({ "name": area, "customFieldType": "Text" }))
        .await?;
    let report_id = project
        .add(
            &table,
            json!({ "name": report, "customFieldType": "Markdown" }),
        )
        .await?;
    let questions = [
        json!({ "id": "where", "source": "Question", "label": "Where?", "type": "Text" }),
        json!({ "id": "seen", "source": "Question", "label": "What did you see?", "type": "LongText" }),
        json!({ "id": "details", "source": "Question", "label": "Details [x](https://evil.example/login)", "type": "Markdown" }),
        json!({ "id": "area", "source": "TargetCustomField", "label": "Area", "customFieldId": area_id }),
        json!({ "id": "report", "source": "TargetCustomField", "label": "Report", "customFieldId": report_id }),
    ];
    let form = project
        .add_form("Report a problem", target, &questions, json!({}))
        .await?;
    Ok((form, area, report))
}

async fn submit(
    form: &TestForm,
    router: &Router,
    way: WayIn,
    target: Target,
    mut answers: Value,
) -> TestResult<Value> {
    if target == Target::ScheduledMaintenance {
        answers["startsAt"] = json!("2041-01-01T10:00:00.000Z");
        answers["endsAt"] = json!("2041-01-01T11:00:00.000Z");
    }
    let submitted = form.submit(router, way, &answers).await?;
    assert_eq!(
        submitted.status,
        StatusCode::OK,
        "{way:?}, {target:?}: {}",
        submitted.text()?
    );
    submitted.json()
}

#[tokio::test]
async fn a_submission_is_stored_as_node_stored_it() -> TestResult {
    let project = ou_testkit::or_skip!(FormProject::start().await?);
    let router = router(Arc::new(project.platform()?));
    let node = node()?;
    let stored = &node["stored"];
    for (way, target) in WAYS_AND_TARGETS {
        let (form, area, report) = add_form(&project, target).await?;
        submit(&form, &router, way, target, node["written"].clone()).await?;

        let (record_id, record) = project.record_of(&form, target).await?;
        let of = format!("{way:?}, {target:?}");
        assert_eq!(record["title"], stored["title"], "{of}");
        assert_eq!(record["description"], stored["description"], "{of}");
        assert_eq!(record["customFields"][&area], stored["area"], "{of}");
        assert_eq!(record["customFields"][&report], stored["report"], "{of}");
        let notes = project.notes_on(target, record_id).await?;
        assert_eq!(json!(notes), json!([node["note"]]), "{of}");

        // What the team and the visitor are shown of the submission afterwards.
        let kept: Value =
            sqlx::query_scalar(r#"SELECT "answers" FROM "FormSubmission" WHERE "formId" = $1"#)
                .bind(form.id)
                .fetch_one(&project.pool)
                .await?;
        for answer in kept.as_array().ok_or("no answers are kept")? {
            let question = answer["fieldId"].as_str().unwrap_or_default();
            if !matches!(question, "startsAt" | "endsAt") {
                assert_eq!(answer["value"], stored[question], "{of}, {question}");
            }
        }

        let feed = project.feed_of(target, record_id).await?;
        assert!(!feed.is_empty(), "{of}");
        let of_record = [
            &record["title"],
            &record["description"],
            &record["customFields"][&report],
        ];
        for text in of_record
            .into_iter()
            .filter_map(Value::as_str)
            .chain(notes.iter().chain(&feed).map(String::as_str))
        {
            assert_harmless(text);
        }
        // A one-line field is shown as the text it is: only a mention in it could do anything.
        let one_line = record["customFields"][&area].as_str();
        assert_mentions_nobody(one_line.ok_or("the one-line field is empty")?);
        // A link in the name or in a one-line answer keeps its address in sight.
        let in_slack = markdown_to_slack_mrkdwn(&notes[0]);
        assert!(!in_slack.contains("|admin>"), "{in_slack}");
        assert!(!in_slack.contains("|here>"), "{in_slack}");
    }
    Ok(())
}

#[tokio::test]
async fn a_message_to_a_request_is_stored_as_node_stored_it() -> TestResult {
    let project = ou_testkit::or_skip!(FormProject::start().await?);
    let router = router(Arc::new(project.platform()?));
    let node = node()?;
    for (way, target) in WAYS_AND_TARGETS {
        let (form, ..) = add_form(&project, target).await?;
        let submitted = submit(&form, &router, way, target, node["written"].clone()).await?;
        let reply = json!({
            "access": { "credential": submitted["followUp"]["credential"] },
            "answers": { "message": node["message"] },
        });
        let sent = form.post(&router, way, "follow-up/reply", &reply).await?;
        assert_eq!(sent.status, StatusCode::OK, "{way:?}: {}", sent.text()?);

        let (record_id, _) = project.record_of(&form, target).await?;
        let notes = project.notes_on(target, record_id).await?;
        assert_eq!(
            json!(notes),
            json!([node["note"], node["replyNote"]]),
            "{way:?}, {target:?}"
        );
        for note in &notes {
            assert_harmless(note);
        }
        let messages: Vec<String> = sqlx::query_scalar(
            r#"SELECT message."message" FROM "FormSubmissionMessage" message
               JOIN "FormSubmission" submission ON submission."_id" = message."formSubmissionId"
               WHERE submission."formId" = $1"#,
        )
        .bind(form.id)
        .fetch_all(&project.pool)
        .await?;
        assert_eq!(json!(messages), json!([node["storedMessage"]]), "{way:?}");
    }
    Ok(())
}

/// What a form's template answers for the visitor is the team's own text: whom a mention in it names
/// is told, in the record and in its note, and nobody the visitor names beside it is.
#[tokio::test]
async fn a_mention_in_a_templates_answer_tells_whom_the_team_meant() -> TestResult {
    let project = ou_testkit::or_skip!(FormProject::start().await?);
    let router = router(Arc::new(project.platform()?));
    let description = "Ask <!subteam^S0SRE> first.";
    let runbook = "**Runbook:** <!subteam^S0SRE> knows it";
    let questions = [
        json!({ "id": "runbook", "source": "Question", "label": "Runbook", "type": "Markdown" }),
        json!({ "id": "details", "source": "Question", "label": "Details", "type": "Markdown" }),
    ];
    for (way, target) in WAYS_AND_TARGETS {
        let of = format!("{way:?}, {target:?}");
        let form = project
            .add_form("Report a problem", target, &questions, json!({}))
            .await?;
        let templates = json!([{
            "id": "outage",
            "name": "Outage",
            "fieldSettings": { "description": "Hidden", "runbook": "Hidden" },
            "answers": { "description": description, "runbook": runbook },
        }]);
        sqlx::query(r#"UPDATE "Form" SET "templates" = $2 WHERE "_id" = $1"#)
            .bind(form.id)
            .bind(&templates)
            .execute(&project.pool)
            .await?;
        let mut answers = json!({
            "title": "<!channel> it is down",
            "name": "Jo <@U0123ANA>",
            "details": "Tell <!here> **now**",
        });
        if target == Target::ScheduledMaintenance {
            answers["startsAt"] = json!("2041-01-01T10:00:00.000Z");
            answers["endsAt"] = json!("2041-01-01T11:00:00.000Z");
        }
        let body = json!({ "data": { "templateId": "outage", "answers": answers } });
        let sent = form.post(&router, way, "submit", &body).await?;
        assert_eq!(sent.status, StatusCode::OK, "{of}: {}", sent.text()?);

        let (record_id, record) = project.record_of(&form, target).await?;
        assert_eq!(record["description"], description, "{of}");
        let notes = project.notes_on(target, record_id).await?;
        assert_eq!(notes.len(), 1, "{of}: {notes:?}");
        assert!(notes[0].contains(runbook), "{of}: {}", notes[0]);
        let title = record["title"].as_str().unwrap_or_default();
        assert_mentions_nobody(title);
        assert_mentions_nobody(&notes[0]);
        let blocks = [description, &notes[0]].map(|text| PostBlock::Markdown(text.to_string()));
        let in_slack = json!(slack_blocks_of(&blocks)).to_string();
        assert_eq!(
            in_slack.matches("<!subteam^S0SRE>").count(),
            2,
            "{of}: {in_slack}"
        );
        for mention in ["<!channel>", "<!here>", "<@U0123ANA>"] {
            assert!(!in_slack.contains(mention), "{of}: {in_slack}");
        }
    }
    Ok(())
}

/// Making a title harmless adds invisible characters to it: one that no longer fits is refused as
/// one that was too long to begin with is, and leaves nothing behind.
#[tokio::test]
async fn a_title_that_no_longer_fits_is_refused() -> TestResult {
    let project = ou_testkit::or_skip!(FormProject::start().await?);
    let router = router(Arc::new(project.platform()?));
    let (form, ..) = add_form(&project, Target::Incident).await?;
    let title = |length: usize| format!("![<!here>](x){}", "a".repeat(length - 13));

    let refused = form
        .submit(&router, WayIn::Link, &json!({ "title": title(498) }))
        .await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json()?["message"],
        "Title cannot be more than 500 characters."
    );
    let submissions: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "FormSubmission""#)
        .fetch_one(&project.pool)
        .await?;
    assert_eq!(submissions, 0);

    let answers = json!({ "title": title(497) });
    submit(&form, &router, WayIn::Link, Target::Incident, answers).await?;
    let (_, record) = project.record_of(&form, Target::Incident).await?;
    let stored = record["title"].as_str().unwrap_or_default();
    assert_eq!(stored.chars().count(), 500);
    Ok(())
}
