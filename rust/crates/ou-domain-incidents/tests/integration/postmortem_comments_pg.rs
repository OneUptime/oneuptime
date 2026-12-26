//! What a comment on a postmortem keeps of the words it is on, and whom it says it mentions
//! (Node's `IncidentPostmortemCommentService`).

use crate::incidents_rules_maintenance_pg::{
    id_of, obj, on_a_deep_stack, owner_props, table, TestResult,
};
use crate::rule_entries_pg::World;
use ou_db_pg::{CreateBy, UpdateBy};
use serde_json::{json, Value};
use uuid::Uuid;

const COMMENT: &str = "IncidentPostmortemComment";

/// The text a refusal says.
fn refusal<T>(answer: Result<T, ou_db_pg::DbError>) -> TestResult<String> {
    Ok(answer.err().ok_or("it was not refused")?.to_string())
}

#[test]
fn a_comment_keeps_its_quote_and_mentions_people_by_their_ids_pg() -> TestResult {
    on_a_deep_stack(a_comment_keeps_its_quote_and_mentions_people_by_their_ids)
}

async fn a_comment_keeps_its_quote_and_mentions_people_by_their_ids() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let incident = json!({
        "projectId": w.p.project_id,
        "title": "The db is slow",
        "incidentSeverityId": w.p.sev_low,
    });
    let incident = w.create("Incident", incident, json!({})).await?;
    let props = owner_props(w.p.user_a, w.p.project_id);
    let comment = |column: &str, value: Value| {
        let mut comment = json!({
            "projectId": w.p.project_id, "incidentId": incident, "note": "Was it the pool?",
        });
        comment[column] = value;
        CreateBy::new(obj(comment), props.clone())
    };
    let comments = table(COMMENT)?;

    let cut = format!("{}…", "ü".repeat(1_999));
    for (selected, kept) in [
        ("ü".repeat(1_500), "ü".repeat(1_500)),
        ("ü".repeat(2_000), "ü".repeat(2_000)),
        ("ü".repeat(3_000), cut),
    ] {
        let create = comment("quotedText", json!(selected));
        let saved = w.service.create_with(comments, create).await?.record;
        assert_eq!(saved["quotedText"], json!(kept));
    }

    let bob = w.p.user_b;
    let strangers = |count: usize| -> Vec<Value> {
        let ids = std::iter::repeat_with(|| json!(Uuid::new_v4()));
        ids.take(count).collect()
    };
    let too_many = "A comment mentions at most 25 people. Mention fewer, or post another comment.";
    let no_ids = "Mentioned User IDs must be a list of the IDs of the people the comment mentions.";
    let mut full = strangers(24);
    full.extend([json!(bob), json!(bob.to_string().to_uppercase())]);
    let create = comment("mentionedUserIds", json!(full));
    let saved = w.service.create_with(comments, create).await?.record;
    assert_eq!(saved["mentionedUserIds"], json!([bob]));
    let saved = id_of(&saved)?;
    for (mentions, said) in [
        (json!(strangers(26)), too_many),
        (json!([bob, "bob@example.com"]), no_ids),
        (json!([bob, null]), no_ids),
        (json!(bob), no_ids),
    ] {
        let create = comment("mentionedUserIds", mentions.clone());
        let refused = refusal(w.service.create_with(comments, create).await)?;
        assert_eq!(refused, said, "{mentions}");
        let data = obj(json!({ "mentionedUserIds": mentions }));
        let change = UpdateBy::by_id(saved, data, props.clone());
        let refused = refusal(w.service.update_by(comments, change).await)?;
        assert_eq!(refused, said, "{mentions}");
    }

    // Somebody who was told of more people than one comment names, over its edits, is told once.
    let told: Vec<Value> = strangers(26).into_iter().chain([json!(bob)]).collect();
    sqlx::query(
        r#"UPDATE "IncidentPostmortemComment"
           SET "notifiedUserIds" = $2, "isMentionNotificationPending" = FALSE WHERE "_id" = $1"#,
    )
    .bind(saved)
    .bind(json!(told))
    .execute(&w.pool)
    .await?;
    w.update(COMMENT, saved, json!({ "mentionedUserIds": [bob] }))
        .await?;
    let (mentioned, is_pending): (Value, bool) = sqlx::query_as(
        r#"SELECT "mentionedUserIds", "isMentionNotificationPending"
           FROM "IncidentPostmortemComment" WHERE "_id" = $1"#,
    )
    .bind(saved)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!((mentioned, is_pending), (json!([bob]), false));
    Ok(())
}
