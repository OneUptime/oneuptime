//! A proposal of OneUptime AI's approved, dismissed and undone through
//! `POST /api/data-security-ai-proposal/:id/{approve,dismiss,undo}`, against a real PostgreSQL:
//! a store's owners are added as the person who approved and taken back by Undo; the owners a
//! person picks instead are the ones added; an owner rule is made, run on the stores it matches
//! and taken back; a plan that changed since it was shown, a person without the permission, and
//! a kind this server cannot make each do nothing; a dismissal takes a reason.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use ou_domain_platform::testing::refused_writes::{refuse_updates, PASSES};
use serde_json::{json, Value};
use uuid::Uuid;

/// A team of the project, by name.
async fn team(platform: &Platform, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{id}', 1, '{{project}}', '{name}', '{id}')"#
        )])
        .await?;
    Ok(id)
}

/// A store with no owners, tagged `tags`.
async fn store(platform: &Platform, name: &str, tags: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
                   "sensitivity", "cloudTags", "isArchived")
               VALUES ('{id}', 1, '{{project}}', '{name}', '{id}', 'AWS S3 Bucket', 'aws', 'Restricted',
                   '{tags}', false)"#
        )])
        .await?;
    Ok(id)
}

/// A proposal of `kind` waiting for a person, with `plan`, for `store` and `issue` when given.
async fn proposal(
    platform: &Platform,
    kind: &str,
    plan: &Value,
    store: Option<Uuid>,
    issue: Option<Uuid>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let text = |id: Option<Uuid>| id.map_or_else(|| "NULL".to_string(), |id| format!("'{id}'"));
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "kind", "work", "safety",
                   "status", "title", "plan", "planKey", "planFingerprint", "riskScore", "autonomy",
                   "dataStoreId", "dataSecurityIssueId")
               VALUES ('{id}', 1, '{{project}}', '{kind}', 'Judge', 'ChangesWhoIsTold', 'Proposed',
                   'Make Example Team the owner of Example Store', '{}'::jsonb, 'owners:test', '0000000000000000',
                   50, 'Suggest', {}, {})"#,
            plan.to_string().replace('\'', "''"),
            text(store),
            text(issue)
        )])
        .await?;
    Ok(id)
}

/// The owners plan of `store` that makes `team` its owner.
fn owners_plan(store: Uuid, team: Uuid) -> Value {
    json!({
        "dataStoreId": store.to_string(), "dataStoreName": "Example Store",
        "owners": [{ "kind": "Team", "id": team.to_string(), "ref": "T1", "name": "Example Team",
                     "evidenceIds": ["E1"], "canOpenStore": true }],
        "confidence": "High", "reason": "The cloud tag names Example Team.", "disagreement": "",
        "restsOn": ["E1"], "evidence": [], "candidates": [], "ruleFacts": [], "isSensitive": true
    })
}

async fn press(
    platform: &Platform,
    caller: &crate::support::Caller,
    id: Uuid,
    action: &str,
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    platform
        .post_api(
            caller,
            &format!("/data-security-ai-proposal/{id}/{action}"),
            body,
        )
        .await
}

async fn status_of(platform: &Platform, id: Uuid) -> TestResult<Value> {
    let found = platform
        .read(&format!(
            r#"SELECT "status", "result", "approvedByUserId" IS NOT NULL AS "isApproved", "dismissReason"
               FROM "DataSecurityAiProposal" WHERE "_id" = '{id}'"#
        ))
        .await?;
    Ok(found.into_iter().next().unwrap_or(Value::Null))
}

async fn team_owners(platform: &Platform, store: Uuid) -> TestResult<Vec<Value>> {
    platform
        .read(&format!(
            r#"SELECT "teamId" FROM "DataStoreOwnerTeam" WHERE "dataStoreId" = '{store}' AND "deletedAt" IS NULL"#
        ))
        .await
}

#[tokio::test]
async fn a_store_s_owners_are_added_as_the_person_who_approved_and_undo_takes_them_back(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let member = platform.member("SecurityMember").await?;
    let example = team(&platform, "Example Team").await?;
    let bucket = store(&platform, "Example Store", r#"{"team": "example"}"#).await?;
    let issue = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                   "title", "severity", "status")
               VALUES ('{issue}', 1, '{{project}}', '{bucket}', 'i1', 'no-owner', 'Nobody owns this sensitive store',
                   'High', 'Open')"#
        )])
        .await?;
    let id = proposal(
        &platform,
        "SetStoreOwners",
        &owners_plan(bucket, example),
        Some(bucket),
        Some(issue),
    )
    .await?;

    // A plan that changed since it was shown does nothing.
    let (status, answer) = press(
        &platform,
        &member,
        id,
        "approve",
        json!({ "expectedPlanFingerprint": "0000" }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer, refused("This proposal changed since it was shown to you, so nothing was done. Look at what it changes now before you approve."));
    assert!(team_owners(&platform, bucket).await?.is_empty());

    let (status, answer) = press(
        &platform,
        &member,
        id,
        "approve",
        json!({ "expectedApprovalStep": "only" }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["status"], json!("Applied"));
    assert_eq!(answer["waitsForSecondApproval"], json!(false));
    assert_eq!(
        team_owners(&platform, bucket).await?,
        vec![json!({ "teamId": example.to_string() })]
    );
    let kept = status_of(&platform, id).await?;
    assert_eq!(kept["status"], json!("Applied"));
    assert_eq!(kept["isApproved"], json!(true));
    assert_eq!(kept["result"]["changedBeforeApproving"], json!(false));
    assert_eq!(kept["result"]["owners"][0]["kind"], json!("Team"));
    // The store's own check decides: it is checked again.
    assert!(!platform
        .take_jobs("DataSecurity:EvaluateProject")
        .await?
        .is_empty());
    let lines = platform
        .read(&format!(
            r#"SELECT "feedInfoInMarkdown", "dataSecurityAiProposalId" FROM "DataSecurityIssueFeed"
               WHERE "dataSecurityIssueId" = '{issue}' AND "dataSecurityIssueFeedEventType" = 'AiChangeMade'"#
        ))
        .await?;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        lines[0]["feedInfoInMarkdown"],
        json!("Approved OneUptime AI's proposal **Make Example Team the owner of Example Store**, and the change was made with this person's permissions. Owners added from OneUptime AI's proposal: **Example Team**. They are told, as any owner is, and the store is being checked again.")
    );
    assert_eq!(lines[0]["dataSecurityAiProposalId"], json!(id.to_string()));

    // Pressed again, it is no longer waiting.
    let (status, answer) = press(&platform, &member, id, "approve", json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        answer,
        refused("Someone else just acted on this proposal. Refresh to see where it stands.")
    );

    // Undo removes exactly the owners it added.
    let (status, answer) = press(&platform, &member, id, "undo", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["status"], json!("Undone"));
    assert!(team_owners(&platform, bucket).await?.is_empty());
    assert_eq!(status_of(&platform, id).await?["status"], json!("Undone"));
    let (status, _) = press(&platform, &member, id, "undo", json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn the_owners_a_person_picks_instead_are_the_ones_added() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let member = platform.member("SecurityMember").await?;
    let proposed = team(&platform, "Example Team").await?;
    let picked = team(&platform, "Second Example Team").await?;
    let bucket = store(&platform, "Example Store", "{}").await?;
    let id = proposal(
        &platform,
        "SetStoreOwners",
        &owners_plan(bucket, proposed),
        Some(bucket),
        None,
    )
    .await?;
    let (status, answer) = press(
        &platform,
        &member,
        id,
        "approve",
        json!({ "changes": { "owners": [{ "kind": "Team", "id": picked.to_string() }] } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        team_owners(&platform, bucket).await?,
        vec![json!({ "teamId": picked.to_string() })]
    );
    let kept = status_of(&platform, id).await?;
    assert_eq!(kept["result"]["changedBeforeApproving"], json!(true));
    assert_eq!(
        kept["result"]["approvedOwners"][0]["name"],
        json!("Second Example Team")
    );
    Ok(())
}

/// The change is made by then, or could not be, and nothing else knows which.
#[tokio::test]
async fn what_came_of_an_approved_change_is_said_once_the_database_takes_it() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let member = platform.member("SecurityMember").await?;
    let example = team(&platform, "Example Team").await?;
    let bucket = store(&platform, "Example Store", "{}").await?;
    for (plan, answers, says, owners) in [
        // It does not say whose store it is for.
        (json!({}), StatusCode::BAD_REQUEST, "Failed", 0),
        (owners_plan(bucket, example), StatusCode::OK, "Applied", 1),
    ] {
        let id = proposal(&platform, "SetStoreOwners", &plan, Some(bucket), None).await?;
        let about = format!(r#""status": "{says}""#);
        refuse_updates(&platform.pool, "DataSecurityAiProposal", &about, 2, PASSES).await?;
        let (status, answer) = press(&platform, &member, id, "approve", json!({})).await?;
        assert_eq!(status, answers, "{answer}");
        assert_eq!(status_of(&platform, id).await?["status"], json!(says));
        assert_eq!(team_owners(&platform, bucket).await?.len(), owners);
    }
    Ok(())
}

#[tokio::test]
async fn a_person_without_the_permission_or_a_kind_this_server_cannot_make_does_nothing(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let viewer = platform.member("SecurityViewer").await?;
    let member = platform.member("SecurityMember").await?;
    let example = team(&platform, "Example Team").await?;
    let bucket = store(&platform, "Example Store", "{}").await?;
    let id = proposal(
        &platform,
        "SetStoreOwners",
        &owners_plan(bucket, example),
        Some(bucket),
        None,
    )
    .await?;
    let (status, answer) = press(&platform, &viewer, id, "approve", json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert_eq!(answer, refused("Approving this adds teams as owners of data stores, and you do not have permission to add them. Ask a Project Owner or Project Admin, or for Create Data Store Team Owner."));
    assert_eq!(status_of(&platform, id).await?["status"], json!("Proposed"));
    // Dismissing takes the permission to change issues, and a reason.
    let (status, answer) = press(
        &platform,
        &viewer,
        id,
        "dismiss",
        json!({ "reason": "Not ours" }),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    let (status, answer) =
        press(&platform, &member, id, "dismiss", json!({ "reason": "  " })).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        answer,
        refused("Say why you are dismissing this proposal, so OneUptime AI and your team know.")
    );

    // A kind this server cannot make: refused, and still dismissable.
    let unknown = proposal(
        &platform,
        "FutureUnknownKind",
        &json!({}),
        Some(bucket),
        None,
    )
    .await?;
    let (status, answer) = press(&platform, &member, unknown, "approve", json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer, refused("This kind of proposal is not one this version of OneUptime can make, so nothing was done."));
    let (status, answer) = press(
        &platform,
        &member,
        unknown,
        "dismiss",
        json!({ "reason": "Not needed" }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let kept = status_of(&platform, unknown).await?;
    assert_eq!(kept["status"], json!("Dismissed"));
    assert_eq!(kept["dismissReason"], json!("Not needed"));
    let lines = platform
        .read(&format!(
            r#"SELECT "feedInfoInMarkdown" FROM "DataStoreFeed"
               WHERE "dataStoreId" = '{bucket}' AND "dataStoreFeedEventType" = 'AiProposalDismissed'"#
        ))
        .await?;
    assert_eq!(
        lines,
        vec![
            json!({ "feedInfoInMarkdown": "Dismissed OneUptime AI's proposal **Make Example Team the owner of Example Store**: Not needed" })
        ]
    );

    // A proposal of another project, or none, is not found the same way.
    let (status, _) = press(&platform, &member, Uuid::new_v4(), "approve", json!({})).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = platform
        .post_api(
            &member,
            "/data-security-ai-proposal/not-an-id/approve",
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn an_owner_rule_is_made_run_on_the_stores_it_matches_and_taken_back() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let member = platform.member("SecurityMember").await?;
    let example = team(&platform, "Example Team").await?;
    let mut tagged = Vec::new();
    for name in ["example-store-1", "example-store-2", "example-store-3"] {
        tagged.push(store(&platform, name, r#"{"team": "example"}"#).await?);
    }
    let other = store(&platform, "Other Example Store", r#"{"team": "other"}"#).await?;
    let plan = json!({
        "fact": { "kind": "CloudTag", "key": "team", "value": "example" },
        "ruleName": "Example Team owns stores tagged team=example",
        "cloudTagPattern": "^team=example$",
        "owners": [{ "kind": "Team", "id": example.to_string(), "name": "Example Team" }],
        "dataStoreIds": tagged.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        "preview": { "matchingStores": 3, "alreadyOwned": 0, "storeNames": [], "previewedAt": "2026-12-19T00:00:00.000Z" }
    });
    let id = proposal(&platform, "CreateOwnerRule", &plan, None, None).await?;
    let (status, answer) = press(&platform, &member, id, "approve", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let rules = platform
        .read(
            r#"SELECT rule."name", rule."cloudTagPattern", rule."notifyOwners",
                      ARRAY(SELECT link."teamId" FROM "DataStoreOwnerRuleTeam" link
                            WHERE link."dataStoreOwnerRuleId" = rule."_id") AS "teams"
               FROM "DataStoreOwnerRule" rule WHERE rule."projectId" = '{project}' AND rule."deletedAt" IS NULL"#,
        )
        .await?;
    assert_eq!(
        rules,
        vec![
            json!({ "name": "Example Team owns stores tagged team=example", "cloudTagPattern": "^team=example$",
                     "notifyOwners": true, "teams": [example.to_string()] })
        ]
    );
    for store in &tagged {
        assert_eq!(
            team_owners(&platform, *store).await?,
            vec![json!({ "teamId": example.to_string() })]
        );
    }
    assert!(team_owners(&platform, other).await?.is_empty());
    let kept = status_of(&platform, id).await?;
    assert_eq!(kept["result"]["storesMatched"], json!(3));
    assert_eq!(kept["result"]["owners"].as_array().map(Vec::len), Some(3));

    // Undo deletes the rule and the owners it added.
    let (status, answer) = press(&platform, &member, id, "undo", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    for store in &tagged {
        assert!(team_owners(&platform, *store).await?.is_empty());
    }
    let left = platform
        .read(r#"SELECT "_id" FROM "DataStoreOwnerRule" WHERE "projectId" = '{project}' AND "deletedAt" IS NULL"#)
        .await?;
    assert!(left.is_empty(), "{left:?}");
    Ok(())
}

/// When undoing an applied proposal fails (or when a proposal kind cannot be undone), `undo`
/// restores the prior status (`Applied`) and clears `undoneByUserId`/`undoneAt` rather than
/// leaving the proposal stuck as `Undone`.
#[tokio::test]
async fn undo_failure_rolls_back_status_and_non_undoable_kinds_are_refused() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let member = platform.member("SecurityMember").await?;
    let example = team(&platform, "Example Team").await?;
    let bucket = store(&platform, "Example Store", "{}").await?;

    // 1. Apply a SetStoreOwners proposal, then refuse the DELETE on `DataStoreOwnerTeam` so
    //    `undo_store_owners` fails -> status rolls back to `Applied` and
    //    `undoneByUserId`/`undoneAt` are cleared while the owner row remains active.
    let id = proposal(
        &platform,
        "SetStoreOwners",
        &owners_plan(bucket, example),
        Some(bucket),
        None,
    )
    .await?;
    let (status, answer) = press(&platform, &member, id, "approve", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let bucket_id = bucket.to_string();
    let refuse_delete_fn = format!(
        r#"CREATE OR REPLACE FUNCTION "refuse_delete_DataStoreOwnerTeam"() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
             IF strpos(to_jsonb(OLD)::text, '{bucket_id}') > 0 THEN
               IF nextval('"refused_delete_DataStoreOwnerTeam"') <= 1 THEN
                 RAISE EXCEPTION 'the row is refused';
               END IF;
             END IF;
             RETURN OLD;
           END $$"#
    );
    platform
        .run(&[
            r#"DROP TRIGGER IF EXISTS "refuse_delete" ON "DataStoreOwnerTeam""#,
            r#"DROP SEQUENCE IF EXISTS "refused_delete_DataStoreOwnerTeam""#,
            r#"CREATE SEQUENCE "refused_delete_DataStoreOwnerTeam""#,
            &refuse_delete_fn,
            r#"CREATE TRIGGER "refuse_delete" BEFORE DELETE ON "DataStoreOwnerTeam"
               FOR EACH ROW EXECUTE FUNCTION "refuse_delete_DataStoreOwnerTeam"()"#,
        ])
        .await?;

    let (undo_status, _) = press(&platform, &member, id, "undo", json!({})).await?;
    assert!(
        undo_status.is_server_error(),
        "expected undo failure, got {undo_status}"
    );
    let kept = platform
        .read(&format!(
            r#"SELECT "status", "undoneByUserId" IS NULL AS "undoneByCleared",
                      "undoneAt" IS NULL AS "undoneAtCleared"
               FROM "DataSecurityAiProposal" WHERE "_id" = '{id}'"#
        ))
        .await?;
    assert_eq!(
        kept,
        vec![json!({
            "status": "Applied",
            "undoneByCleared": true,
            "undoneAtCleared": true
        })]
    );
    assert_eq!(team_owners(&platform, bucket).await?.len(), 1);

    // 2. Non-undoable kinds (FixTelemetryLeaksInCode, FixIssueGroupInCode, FixIssueGroupInCloud)
    //    are refused as NotAuthorized without changing their Applied status.
    for kind in [
        "FixTelemetryLeaksInCode",
        "FixIssueGroupInCode",
        "FixIssueGroupInCloud",
    ] {
        let p_id = proposal(&platform, kind, &json!({}), Some(bucket), None).await?;
        platform
            .run(&[&format!(
                r#"UPDATE "DataSecurityAiProposal" SET "status" = 'Applied' WHERE "_id" = '{p_id}'"#
            )])
            .await?;
        let (st, _) = press(&platform, &member, p_id, "undo", json!({})).await?;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "kind={kind}");
        assert_eq!(
            status_of(&platform, p_id).await?["status"],
            json!("Applied")
        );
    }
    Ok(())
}
