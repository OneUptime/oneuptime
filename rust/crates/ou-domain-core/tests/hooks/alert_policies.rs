//! Network alert policies, written through the generic CRUD API with the server's hooks: a
//! policy that could make no monitor, or would take somebody else's for its own, is refused in
//! the words of Node's `NetworkAlertPolicyService`, when it is made and when it is changed
//! (#17187).

use crate::api::{id_of, ok, Api, Res};
use axum::http::StatusCode;
use ou_domain_core::network_parity::register_network_hooks;
use ou_domain_core::network_rules::register_network_rule_hooks;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

type TestResult = Res<()>;

const POLICY: &str = "network-alert-policy";
const RULE: &str = "network-device-auto-import-rule";

async fn start() -> Res<Option<Api>> {
    Api::start(|registry| {
        register_network_hooks(registry)?;
        register_network_rule_hooks(registry)
    })
    .await
}

/// A monitor template of the project `project`, whose one step fits a rule and a policy.
async fn template(api: &Api, project: Uuid, kind: &str) -> Res<String> {
    let id = Uuid::new_v4();
    let step = match kind {
        "Network Device" => json!({ "networkDeviceMonitor": { "networkDeviceId": "" } }),
        _ => json!({ "monitorDestination": { "_type": "Hostname", "value": "device" } }),
    };
    let steps = json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "_type": "MonitorStep", "value": step },
    ] } });
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "projectId", "templateName", "slug", "monitorType", "monitorSteps", "version")
           VALUES ($1, $2, $3, $4, $3, $5, 1)"#,
    )
    .bind(id)
    .bind(project)
    .bind(kind)
    .bind(format!("template-{id}"))
    .bind(steps)
    .execute(&api.pool)
    .await?;
    Ok(id.to_string())
}

/// A project that is somebody else's.
async fn other_project(api: &Api) -> Res<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Globex', $2, 1)"#,
    )
    .bind(id)
    .bind(format!("globex-{id}"))
    .execute(&api.pool)
    .await?;
    Ok(id)
}

/// A site, a role or a label of a project.
async fn record(api: &Api, project: Uuid, table: &str) -> Res<String> {
    let id = Uuid::new_v4();
    let (columns, values) = match table {
        "NetworkDeviceRole" => (r#", "key""#, ", 'key-' || $1::text"),
        "Label" => (r#", "color""#, ", '#000000'"),
        _ => ("", ""),
    };
    let insert = format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "name", "slug", "version"{columns})
           VALUES ($1, $2, $1::text, $1::text, 1{values})"#
    );
    sqlx::query(sqlx::AssertSqlSafe(insert))
        .bind(id)
        .bind(project)
        .execute(&api.pool)
        .await?;
    Ok(id.to_string())
}

/// A policy as it is kept: its name, template, scope and whether it is on.
async fn kept(api: &Api, policy: &str) -> Res<(String, Option<String>, Value, bool)> {
    Ok(sqlx::query_as(
        r#"SELECT "name", "monitorTemplateId"::text, "scope", "isEnabled"
           FROM "NetworkAlertPolicy" WHERE "_id" = $1::uuid"#,
    )
    .bind(policy)
    .fetch_one(&api.pool)
    .await?)
}

#[tokio::test]
async fn a_policy_takes_no_template_that_something_else_makes_monitors_from() -> TestResult {
    let api = or_skip!(start().await?);
    let project = api.project;
    let (of_rule, own, another, ping) = (
        template(&api, project, "Network Device").await?,
        template(&api, project, "Network Device").await?,
        template(&api, project, "Network Device").await?,
        template(&api, project, "Ping").await?,
    );
    let theirs = template(&api, other_project(&api).await?, "Network Device").await?;
    ok(api
        .create(RULE, json!({ "name": "Stores", "ipMatchTarget": "10.0.0.0/8", "monitorTemplateId": of_rule }))
        .await?);
    // What the rule made: a device and its monitor, which no policy owns.
    let (device, monitor): (Uuid, Uuid) = sqlx::query_as(
        r#"WITH "device" AS (
             INSERT INTO "NetworkDevice" ("projectId", "name", "slug", "hostname", "version")
             VALUES ($1, 'store-sw', 'store-sw', '10.0.0.1', 1) RETURNING "_id"
           ), "status" AS (
             INSERT INTO "MonitorStatus" ("projectId", "name", "slug", "color", "priority", "isOperationalState", "version")
             VALUES ($1, 'Operational', 'operational', '#00ff00', 1, TRUE, 1) RETURNING "_id"
           )
           INSERT INTO "Monitor" ("projectId", "name", "slug", "monitorType", "autoProvisionedNetworkDeviceId",
             "monitorTemplateId", "currentMonitorStatusId", "version")
           SELECT $1, 'store-sw', 'store-sw-monitor', 'Network Device', "device"."_id", $2::uuid, "status"."_id", 1
           FROM "device", "status"
           RETURNING "autoProvisionedNetworkDeviceId", "_id""#,
    )
    .bind(project)
    .bind(&of_rule)
    .fetch_one(&api.pool)
    .await?;

    let policy = |template: &str| json!({ "name": "Switches", "monitorTemplateId": template });
    let refusals = [
        (
            of_rule.as_str(),
            "This Monitor Template is used by an auto-import rule; pick a different template.",
        ),
        (
            ping.as_str(),
            "Monitor Template must be a Network Device monitor template.",
        ),
    ];
    for (template, refusal) in refusals {
        api.refuses_creates(POLICY, &[(policy(template), refusal)])
            .await?;
    }
    for nobodys in [theirs, Uuid::new_v4().to_string()] {
        let (status, _) = api.create(POLICY, policy(&nobodys)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    let first = id_of(&ok(api.create(POLICY, policy(&own)).await?));
    let second = json!({ "name": "Routers", "monitorTemplate": { "_id": another } });
    let second = id_of(&ok(api.create(POLICY, second).await?));
    let taken = "Another alert policy already uses this Monitor Template.";
    api.refuses_creates(
        POLICY,
        &[(json!({ "name": "More", "monitorTemplateId": own }), taken)],
    )
    .await?;
    for (template, refusal) in refusals.into_iter().chain([(own.as_str(), taken)]) {
        let cases = [
            (json!({ "monitorTemplateId": template }), refusal),
            (json!({ "monitorTemplate": { "_id": template } }), refusal),
        ];
        api.refuses_updates(POLICY, &second, &cases).await?;
    }
    let required = [(
        json!({ "monitorTemplateId": null }),
        "Monitor Template is required.",
    )];
    api.refuses_updates(POLICY, &second, &required).await?;
    assert_eq!(kept(&api, &second).await?.1, Some(another.clone()));

    // The form sends a policy's own template back with every save.
    ok(api
        .update(
            POLICY,
            &first,
            json!({ "name": " Access switches ", "monitorTemplateId": own, "isEnabled": true }),
        )
        .await?);
    assert_eq!(kept(&api, &first).await?.0, "Access switches");
    let left: (Option<Uuid>, Option<bool>, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "networkAlertPolicyId", "disableActiveMonitoring", "autoProvisionedNetworkDeviceId"
           FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(left.0, None, "the rule's monitor is nobody else's");
    assert_ne!(left.1, Some(true), "and still watches");
    assert_eq!(left.2, Some(device));
    Ok(())
}

#[tokio::test]
async fn a_policy_covers_only_sites_roles_and_labels_the_project_has() -> TestResult {
    let api = or_skip!(start().await?);
    let globex = other_project(&api).await?;
    let own = template(&api, api.project, "Network Device").await?;
    let policy =
        |scope: Value| json!({ "name": "Switches", "monitorTemplateId": own, "scope": scope });
    let lists = [
        ("siteIds", "NetworkSite", "Network Site"),
        (
            "networkDeviceRoleIds",
            "NetworkDeviceRole",
            "Network Device Role",
        ),
        ("labelIds", "Label", "Label"),
    ];
    let mut covered = json!({});
    for (list, table, subject) in lists {
        let ours = record(&api, api.project, table).await?;
        let theirs = record(&api, globex, table).await?;
        for (ids, refusal) in [
            (
                json!([ours, theirs]),
                format!("{subject} {theirs} does not belong to this project."),
            ),
            (
                json!(["berlin"]),
                format!("\"berlin\" is not a valid {subject} ID."),
            ),
            // One id may be written without a list.
            (
                json!("berlin"),
                format!("\"berlin\" is not a valid {subject} ID."),
            ),
        ] {
            api.refuses_creates(POLICY, &[(policy(json!({ (list): ids })), &refusal)])
                .await?;
        }
        covered[list] = json!([ours]);
    }

    let id = id_of(&ok(api.create(POLICY, policy(covered.clone())).await?));
    assert_eq!(kept(&api, &id).await?.2, covered);
    for (list, table, subject) in lists {
        let theirs = record(&api, globex, table).await?;
        let mut scope = covered.clone();
        scope[list] = json!([theirs]);
        let refusal = format!("{subject} {theirs} does not belong to this project.");
        api.refuses_updates(POLICY, &id, &[(json!({ "scope": scope }), &refusal)])
            .await?;
    }
    assert_eq!(kept(&api, &id).await?.2, covered);

    // The site is deleted: the policy, whose form sends the whole scope, is still changed.
    let site = covered["siteIds"][0].as_str().ok_or("no site")?.to_string();
    sqlx::query(r#"UPDATE "NetworkSite" SET "deletedAt" = now() WHERE "_id" = $1::uuid"#)
        .bind(&site)
        .execute(&api.pool)
        .await?;
    ok(api
        .update(
            POLICY,
            &id,
            json!({ "name": "Access switches", "scope": covered }),
        )
        .await?);
    assert_eq!(kept(&api, &id).await?.2, covered);
    // But no other policy starts to cover it.
    let refusal = format!("Network Site {site} does not belong to this project.");
    api.refuses_creates(POLICY, &[(policy(json!({ "siteIds": [site] })), &refusal)])
        .await?;
    Ok(())
}

/// A policy makes monitors as OneUptime itself, and they are paid for.
#[tokio::test]
async fn whoever_gives_a_policy_its_template_may_create_monitors_and_read_it() -> TestResult {
    let api = or_skip!(start().await?);
    let (own, another) = (
        template(&api, api.project, "Network Device").await?,
        template(&api, api.project, "Network Device").await?,
    );
    let on_policies = [
        "CreateNetworkAlertPolicy",
        "ReadNetworkAlertPolicy",
        "EditNetworkAlertPolicy",
    ];
    let with = |more: &[&'static str]| -> Vec<&'static str> {
        on_policies.iter().chain(more).copied().collect()
    };
    let policy = json!({ "name": "Switches", "monitorTemplateId": own, "isEnabled": false });
    let id = id_of(&ok(api.create(POLICY, policy).await?));
    let before = kept(&api, &id).await?;

    for permissions in [
        with(&[]),
        with(&["ReadMonitorTemplate"]),
        with(&["CreateProjectMonitor"]),
    ] {
        let key = api.api_key(&permissions);
        let new = json!({ "name": "Routers", "monitorTemplateId": another });
        let mut answers = vec![api.create_with_api_key(key, POLICY, new).await?];
        for data in [
            json!({ "monitorTemplateId": another }),
            json!({ "isEnabled": true }),
        ] {
            answers.push(api.update_with_api_key(key, POLICY, &id, data).await?);
        }
        for (status, body) in answers {
            assert!(status.is_client_error(), "{permissions:?} {status} {body}");
        }
    }
    assert_eq!(kept(&api, &id).await?, before);

    // What makes no monitors needs neither.
    let key = api.api_key(&with(&[]));
    for data in [json!({ "name": "Access" }), json!({ "isEnabled": false })] {
        ok(api.update_with_api_key(key, POLICY, &id, data).await?);
    }
    let key = api.api_key(&with(&["ReadMonitorTemplate", "CreateProjectMonitor"]));
    let changed = json!({ "monitorTemplateId": another, "isEnabled": true });
    ok(api.update_with_api_key(key, POLICY, &id, changed).await?);
    let (_, template, _, is_enabled) = kept(&api, &id).await?;
    assert_eq!((template, is_enabled), (Some(another), true));
    Ok(())
}
