//! The groups of issues one mistake made (`/data-security/issue-groups`), as each reader reads
//! them: whole for a reader of issues across the project, cut down to the stores a reader held to
//! a label may read, and none of a group of which they read fewer than two issues.

use crate::common::TestResult;
use crate::support::Platform;
use axum::http::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

/// The group `id` of a list.
fn group_of(list: &Value, id: Uuid) -> Option<&Value> {
    list["groups"]
        .as_array()?
        .iter()
        .find(|group| group["groupId"] == json!(id.to_string()))
}

/// The ids of a list's groups, in its order.
fn ids_of(list: &Value) -> Vec<String> {
    list["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|group| group["groupId"].as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn each_reader_reads_the_groups_of_the_stores_they_may_read() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let label = Uuid::new_v4().to_string();
    let viewer = platform.member("SecurityViewer").await?;
    let (held, _) = platform
        .member_with(&[("ReadDataSecurityIssue", &[label.clone()][..])])
        .await?;
    let outsider = platform.member("ReadIncident").await?;
    let (eu, us, ap) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (open, fixed, old) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let task = Uuid::new_v4();
    let (i1, i2, i3) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let facts = r#"{"cause": "Tags", "checkId": "public-store", "tag": ["module", "static-site"],
                    "tagRole": "Module", "tags": [["module", "static-site"]], "provider": "aws",
                    "storeKind": "AWS S3 Bucket"}"#;
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{label}', 1, '{{project}}', 'eu', 'eu', '#000000')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "provider", "region", "cloudTags")
                   VALUES ('{eu}', 1, '{{project}}', 'exports-eu', 'a', 'AWS S3 Bucket', 'aws', 'eu-west-1',
                           '{{"module": "static-site"}}'),
                          ('{us}', 1, '{{project}}', 'exports-us', 'b', 'AWS S3 Bucket', 'aws', 'eu-west-1',
                           '{{"module": "static-site"}}'),
                          ('{ap}', 1, '{{project}}', 'exports-ap', 'c', 'AWS S3 Bucket', 'aws', 'ap-south-1',
                           '{{"module": "static-site"}}')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId")
                   VALUES ('{eu}', '{label}'), ('{us}', '{label}')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId",
                                                         "cause", "facts", "name", "issueCount",
                                                         "openIssueCount", "fixedAt", "codeTaskId")
                   VALUES ('{open}', 1, '{{project}}', 'public-store|aws|tag:module=static-site', 'public-store',
                           'Tags', '{facts}', 'The static site buckets are public', 3, 2, NULL, '{task}'),
                          ('{fixed}', 1, '{{project}}', 'public-store|aws|tag:module=blog', 'public-store',
                           'Tags', '{facts}', NULL, 2, 0, now() - interval '2 days', NULL),
                          ('{old}', 1, '{{project}}', 'public-store|aws|tag:module=old', 'public-store',
                           'Tags', '{facts}', NULL, 2, 0, now() - interval '30 days', NULL)"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey",
                                                    "checkId", "title", "severity", "status",
                                                    "dataSecurityIssueGroupId")
                   VALUES ('{i1}', 1, '{{project}}', '{eu}', 'i1', 'public-store', 'Public', 'High', 'Open', '{open}'),
                          ('{i2}', 1, '{{project}}', '{us}', 'i2', 'public-store', 'Public', 'High', 'Open', '{open}'),
                          ('{i3}', 1, '{{project}}', '{ap}', 'i3', 'public-store', 'Public', 'High', 'Resolved', '{open}'),
                          ('{}', 1, '{{project}}', '{eu}', 'i4', 'public-store', 'Public', 'High', 'Resolved', '{fixed}'),
                          ('{}', 1, '{{project}}', '{ap}', 'i5', 'public-store', 'Public', 'High', 'Resolved', '{fixed}'),
                          ('{}', 1, '{{project}}', '{eu}', 'i6', 'public-store', 'Public', 'High', 'Resolved', '{old}'),
                          ('{}', 1, '{{project}}', '{us}', 'i7', 'public-store', 'Public', 'High', 'Resolved', '{old}')"#,
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
            // The group's fix: a Code task for the eu store's issue, with its pull request.
            &format!(
                r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeFixTaskType",
                                        "taskContext")
                   VALUES ('{task}', 1, '{{project}}', 'CodeFix', 'Completed', 'FixInfrastructureCode',
                           '{{"infrastructureFix": {{"groupId": "{open}", "request": "Block public access.",
                              "stores": [{{"name": "exports-eu", "issueId": "{i1}"}}]}}}}')"#
            ),
            &format!(
                r#"INSERT INTO "AIAgentTaskPullRequest" ("version", "projectId", "title", "aiRunId",
                                                         "pullRequestUrl", "pullRequestNumber")
                   VALUES (1, '{{project}}', 'Block public access', '{task}',
                           'https://github.com/acme/infra/pull/7', 7)"#
            ),
        ])
        .await?;

    // A reader of issues across the project: every group whole, the most open first; the one
    // fixed a month ago is not listed.
    let (status, list) = platform
        .post_api(&viewer, "/data-security/issue-groups", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(
        ids_of(&list),
        vec![open.to_string(), fixed.to_string()],
        "{list}"
    );
    assert_eq!(list["largestGroupSize"], 3);
    let group = group_of(&list, open).ok_or("no open group")?;
    assert_eq!(
        (
            &group["issueCount"],
            &group["openIssueCount"],
            &group["fixedIssueCount"]
        ),
        (&json!(3), &json!(2), &json!(1))
    );
    assert_eq!(group["cause"], "Tags");
    assert_eq!(group["checkId"], "public-store");
    assert_eq!(group["name"], "The static site buckets are public");
    assert_eq!(group["facts"]["tag"], json!(["module", "static-site"]));
    // Its pull request is opened; the repository and its address only to who may read Code's.
    assert_eq!(
        group["fix"],
        json!({ "taskId": task.to_string(), "state": "opened" })
    );
    let done = group_of(&list, fixed).ok_or("no fixed group")?;
    assert_eq!(done["openIssueCount"], 0);
    assert!(done.get("name").is_none(), "{done}");
    assert!(done.get("fix").is_none(), "{done}");

    // Asked by id: the group fixed long ago too, whatever it holds.
    let (status, asked) = platform
        .post_api(
            &viewer,
            "/data-security/issue-groups",
            json!({ "groupIds": [old.to_string(), "not-an-id"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{asked}");
    assert_eq!(ids_of(&asked), vec![old.to_string()]);
    assert_eq!(asked["largestGroupSize"], 0);

    // A reader held to the eu label: the open group cut down to its two stores - their counts,
    // no name, the facts of their stores alone, and its pull request, which fixes one of their
    // issues, said as Code says it to them. The fixed group is one of theirs by one issue only:
    // none of theirs.
    let (status, list) = platform
        .post_api(&held, "/data-security/issue-groups", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(ids_of(&list), vec![open.to_string()], "{list}");
    let group = group_of(&list, open).ok_or("no open group")?;
    assert_eq!(
        (
            &group["issueCount"],
            &group["openIssueCount"],
            &group["fixedIssueCount"]
        ),
        (&json!(2), &json!(2), &json!(0))
    );
    assert!(group.get("name").is_none(), "{group}");
    // Both of their stores are in eu-west-1, which all three are not.
    assert_eq!(group["facts"]["region"], "eu-west-1");
    // Code keeps a Data Security fix task from a reader held to labels, the issues it fixes
    // readable or not, until #14836: hidden, with nothing of how it stands.
    assert_eq!(group["fix"], json!({ "taskId": "", "state": "hidden" }));

    // With the project's AI off, no group goes by OneUptime AI's name.
    platform
        .run(&[r#"UPDATE "Project" SET "enableAi" = false WHERE "_id" = '{project}'"#])
        .await?;
    let (_, list) = platform
        .post_api(&viewer, "/data-security/issue-groups", json!({}))
        .await?;
    let group = group_of(&list, open).ok_or("no open group")?;
    assert!(group.get("name").is_none(), "{group}");

    // Someone who reads no Data Security issue is refused as Node refused them.
    let (status, _) = platform
        .post_api(&outsider, "/data-security/issue-groups", json!({}))
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

#[tokio::test]
async fn the_code_that_declares_a_group_is_told_to_who_may_read_its_repository() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let (infra, shop) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let viewer = platform.member("SecurityViewer").await?;
    let coder = platform.member("SecurityViewer,ReadCodeRepository").await?;
    // Two who read the repositories of one label each: the group's carries Infra.
    let (of_infra, _) = platform
        .member_with(&[
            ("SecurityViewer", &[][..]),
            ("ReadCodeRepository", &[infra.clone()][..]),
        ])
        .await?;
    let (of_the_shop, _) = platform
        .member_with(&[
            ("SecurityViewer", &[][..]),
            ("ReadCodeRepository", &[shop.clone()][..]),
        ])
        .await?;
    let (repository, group) = (Uuid::new_v4(), Uuid::new_v4());
    let (eu, us) = (Uuid::new_v4(), Uuid::new_v4());
    let facts = format!(
        r#"{{"cause": "DeclaredCode", "checkId": "public-read", "tag": ["module", "static-site"],
             "tagRole": "Module", "tags": [["module", "static-site"]], "provider": "aws",
             "storeKind": "AWS S3 Bucket",
             "code": {{"repositoryId": "{repository}", "repositoryName": "acme/infra",
                      "paths": ["modules/static-site/main.tf"], "codeKind": "Terraform",
                      "reason": "Named after the module"}}}}"#
    );
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{infra}', 1, '{{project}}', 'Infra', 'infra', '#000000'),
                          ('{shop}', 1, '{{project}}', 'Shop', 'shop', '#000000')"#
            ),
            &format!(
                r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
                       "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
                   VALUES ('{repository}', 1, '{{project}}', 'infra', 'infra-{repository}',
                       'GitHub', 'acme', 'infra', 'main')"#
            ),
            &format!(
                r#"INSERT INTO "CodeRepositoryLabel" ("codeRepositoryId", "labelId")
                   VALUES ('{repository}', '{infra}')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "provider", "region", "cloudTags")
                   VALUES ('{eu}', 1, '{{project}}', 'exports-eu', 'a', 'AWS S3 Bucket', 'aws', 'eu-west-1',
                           '{{"terraform": "true", "module": "static-site"}}'),
                          ('{us}', 1, '{{project}}', 'exports-us', 'b', 'AWS S3 Bucket', 'aws', 'us-east-1',
                           '{{"terraform": "true", "module": "static-site"}}')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId",
                                                         "cause", "facts", "name", "issueCount",
                                                         "openIssueCount")
                   VALUES ('{group}', 1, '{{project}}', 'public-read|aws|tag:module=static-site', 'public-read',
                           'DeclaredCode', '{facts}', 'The buckets of acme/infra are public', 2, 2)"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey",
                                                    "checkId", "title", "severity", "status",
                                                    "dataSecurityIssueGroupId")
                   VALUES ('{}', 1, '{{project}}', '{eu}', 'i1', 'public-read', 'Public', 'High', 'Open', '{group}'),
                          ('{}', 1, '{{project}}', '{us}', 'i2', 'public-read', 'Public', 'High', 'Open', '{group}')"#,
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
        ])
        .await?;

    for (who, caller, is_told) in [
        ("every repository", &coder, true),
        ("those labelled Infra", &of_infra, true),
        ("those labelled Shop", &of_the_shop, false),
        ("no repository", &viewer, false),
    ] {
        // The list: the group is there for each of them, by what its stores have in common.
        let (status, list) = platform
            .post_api(caller, "/data-security/issue-groups", json!({}))
            .await?;
        assert_eq!(status, StatusCode::OK, "{who}: {list}");
        let listed = group_of(&list, group).ok_or("no group")?;
        assert_eq!(listed["issueCount"], 2, "{who}: {list}");
        assert_eq!(listed["facts"]["tag"], json!(["module", "static-site"]));
        // The plan of its fix: one pull request, and where it goes.
        let (status, plan) = platform
            .post_api(
                caller,
                &format!("/data-security-issue-group/{group}/fix-plan"),
                json!({}),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{who}: {plan}");
        let pull_request = &plan["pullRequest"];
        assert_eq!(pull_request["codeKind"], "Terraform", "{who}: {plan}");
        assert_eq!(
            pull_request["stores"].as_array().map(Vec::len),
            Some(2),
            "{who}: {plan}"
        );
        if is_told {
            assert_eq!(listed["name"], "The buckets of acme/infra are public");
            assert_eq!(
                listed["facts"]["code"]["repositoryName"], "acme/infra",
                "{who}"
            );
            assert_eq!(
                pull_request["location"],
                json!({
                    "repositoryId": repository.to_string(),
                    "repositoryName": "acme/infra",
                    "paths": ["modules/static-site/main.tf"],
                }),
                "{who}"
            );
        } else {
            let told = format!("{list}{plan}");
            assert!(!told.contains("acme/infra"), "{who}: {told}");
            assert!(!told.contains("main.tf"), "{who}: {told}");
            assert!(!told.contains(&repository.to_string()), "{who}: {told}");
        }
    }
    Ok(())
}

/// A follow-up Code task turn (`AIRun.codeTaskId` pointing to the first turn) resolves the
/// Data Security issues fixed from its first turn — and a follow-up whose first turn is gone
/// yields no match for a label-scoped reader.
#[tokio::test]
async fn follow_up_code_task_resolves_issues_from_first_turn_or_hides_when_missing() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let label = Uuid::new_v4().to_string();
    let (held, _) = platform
        .member_with(&[("ReadDataSecurityIssue", &[label.clone()][..])])
        .await?;
    let (eu, us, ap) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (g_live, g_orphan) = (Uuid::new_v4(), Uuid::new_v4());
    let (i1, i2, i3, i4, i5, i6) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let (first_turn, reply_turn) = (Uuid::new_v4(), Uuid::new_v4());
    let (deleted_turn, orphan_reply) = (Uuid::new_v4(), Uuid::new_v4());
    let facts = r#"{"cause": "Tags", "checkId": "public-store", "tag": ["module", "static-site"],
                    "tagRole": "Module", "tags": [["module", "static-site"]], "provider": "aws",
                    "storeKind": "AWS S3 Bucket"}"#;
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{label}', 1, '{{project}}', 'eu', 'eu', '#000000')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "provider", "region", "cloudTags")
                   VALUES ('{eu}', 1, '{{project}}', 'exports-eu', 'a', 'AWS S3 Bucket', 'aws', 'eu-west-1',
                           '{{"module": "static-site"}}'),
                          ('{us}', 1, '{{project}}', 'exports-us', 'b', 'AWS S3 Bucket', 'aws', 'eu-west-1',
                           '{{"module": "static-site"}}'),
                          ('{ap}', 1, '{{project}}', 'exports-ap', 'c', 'AWS S3 Bucket', 'aws', 'ap-south-1',
                           '{{"module": "static-site"}}')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId")
                   VALUES ('{eu}', '{label}'), ('{us}', '{label}')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId",
                                                         "cause", "facts", "issueCount", "openIssueCount", "codeTaskId")
                   VALUES ('{g_live}', 1, '{{project}}', 'public-store|aws|tag:module=live', 'public-store',
                           'Tags', '{facts}', 3, 3, '{reply_turn}'),
                          ('{g_orphan}', 1, '{{project}}', 'public-store|aws|tag:module=orphan', 'public-store',
                           'Tags', '{facts}', 3, 3, '{orphan_reply}')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey",
                                                    "checkId", "title", "severity", "status", "dataSecurityIssueGroupId")
                   VALUES ('{i1}', 1, '{{project}}', '{eu}', 'i1', 'public-store', 'Public', 'High', 'Open', '{g_live}'),
                          ('{i2}', 1, '{{project}}', '{us}', 'i2', 'public-store', 'Public', 'High', 'Open', '{g_live}'),
                          ('{i5}', 1, '{{project}}', '{ap}', 'i5', 'public-store', 'Public', 'High', 'Open', '{g_live}'),
                          ('{i3}', 1, '{{project}}', '{eu}', 'i3', 'public-store', 'Public', 'High', 'Open', '{g_orphan}'),
                          ('{i4}', 1, '{{project}}', '{us}', 'i4', 'public-store', 'Public', 'High', 'Open', '{g_orphan}'),
                          ('{i6}', 1, '{{project}}', '{ap}', 'i6', 'public-store', 'Public', 'High', 'Open', '{g_orphan}')"#
            ),
            &format!(
                r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeTaskId",
                                        "codeFixTaskType", "taskContext", "deletedAt")
                   VALUES ('{first_turn}', 1, '{{project}}', 'CodeFix', 'Completed', NULL, 'FixInfrastructureCode',
                           '{{"infrastructureFix": {{"groupId": "{g_live}", "request": "Turn off public access.", "stores": [{{"name": "exports-eu", "issueId": "{i1}"}}]}}}}', NULL),
                          ('{reply_turn}', 1, '{{project}}', 'CodeFix', 'Completed', '{first_turn}', NULL, NULL, NULL),
                          ('{deleted_turn}', 1, '{{project}}', 'CodeFix', 'Completed', NULL, 'FixInfrastructureCode',
                           '{{"infrastructureFix": {{"groupId": "{g_orphan}", "request": "Turn off public access.", "stores": [{{"name": "exports-eu", "issueId": "{i3}"}}]}}}}', NOW()),
                          ('{orphan_reply}', 1, '{{project}}', 'CodeFix', 'Completed', '{deleted_turn}', NULL, NULL, NULL)"#
            ),
        ])
        .await?;

    let (status, list) = platform
        .post_api(&held, "/data-security/issue-groups", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    let live = group_of(&list, g_live).ok_or("live group")?;
    assert_eq!(live["fix"], json!({ "taskId": "", "state": "hidden" }));
    let orphan = group_of(&list, g_orphan).ok_or("orphan group")?;
    assert!(
        orphan.get("fix").is_none(),
        "orphan follow-up whose first turn was deleted must have no fix: {orphan}"
    );
    Ok(())
}
