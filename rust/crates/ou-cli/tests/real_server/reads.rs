//! `list` and `get` against the real API (#14472, finding 11): the default select holds the
//! relations a key may read, as Node's `generateAllFieldsSelect` did, so a script reading an
//! incident's state or labels from `-o json` finds them, and dates come as Node's API wrote
//! them. What `-o json` prints is what the server sent, each key where the server wrote it
//! (#14645). A rule comes with its conditions and with when it pages, so a copy made from it
//! is the same rule (#18512).

use crate::support::{
    pretty_json, raw_field, RealServer, TestResult, ADA_ID, INCIDENT_1, INCIDENT_2, INCIDENT_3,
    INCIDENT_IDENTIFIED,
};
use ou_cli::resources::{
    build_resource_catalog, default_select_for, describe_fields, find_resource, model_fields,
    ModelField,
};
use ou_cli::CliExitCode;
use ou_db_pg::{effective_column_permissions, effective_relation_permissions, DatabaseRequestType};
use serde_json::{json, Map, Value};

#[tokio::test]
async fn get_and_list_hold_the_relations_a_key_may_read() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };

    let get = server
        .cli(&["incident", "get", INCIDENT_1, "-o", "json"])
        .await;
    assert_eq!(get.exit_code, CliExitCode::Success, "{get:?}");
    let incident: Value = serde_json::from_str(&get.stdout)?;
    assert_eq!(
        incident["currentIncidentState"]["_id"], INCIDENT_IDENTIFIED,
        "{incident}"
    );
    assert!(incident.get("labels").is_some(), "{incident}");
    // Dates as Node's API wrote them, which the docs show.
    assert_eq!(incident["createdAt"]["_type"], "DateTime", "{incident}");
    let read = server.answers("POST", &format!("/api/incident/{INCIDENT_1}/get-item"));
    assert_eq!(
        get.stdout,
        pretty_json(read.last().ok_or("the incident was read")?)
    );

    let list = server.cli(&["incident", "list", "-o", "json"]).await;
    assert_eq!(list.exit_code, CliExitCode::Success, "{list:?}");
    let listed = server.answers("POST", "/api/incident/get-list");
    assert_eq!(
        list.stdout,
        pretty_json(raw_field(
            listed.last().ok_or("the incidents were listed")?,
            "data"
        )?)
    );
    let incidents: Value = serde_json::from_str(&list.stdout)?;
    let first = incidents
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["_id"] == INCIDENT_1))
        .ok_or("INC-1 is listed")?;
    assert_eq!(first["currentIncidentState"]["_id"], INCIDENT_IDENTIFIED);
    Ok(())
}

/// What `args` prints, read as JSON. Nothing goes to standard error: no field was left out.
async fn printed(server: &RealServer, args: &[&str]) -> TestResult<Value> {
    let out = server.cli(&[args, &["-o", "json"]].concat()).await;
    assert_eq!(
        (out.exit_code, out.stderr.as_str()),
        (CliExitCode::Success, ""),
        "{args:?}"
    );
    Ok(serde_json::from_str(&out.stdout)?)
}

/// REGRESSION (#18512): a rule was printed without its conditions and without when it pages, so
/// a copy made from it paged for everything, at every hour.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_made_from_a_printed_on_call_rule_is_the_same_rule() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let folder = tempfile::tempdir()?;
    let file = folder.path().join("rule.json");
    let path = file.display().to_string();
    let catalog = build_resource_catalog();
    let at = |time: &str| json!({ "_type": "DateTime", "value": time });
    let hours = json!({
        "startTime": at("2026-01-05T09:00:00.000Z"),
        "endTime": at("2026-01-05T17:00:00.000Z"),
    });
    for (kind, title) in [
        ("incident-on-call-rule", "incidentTitlePattern"),
        ("alert-on-call-rule", "alertTitlePattern"),
        ("incident-episode-on-call-rule", "episodeTitlePattern"),
        ("alert-episode-on-call-rule", "episodeTitlePattern"),
    ] {
        let said = json!({
            "criteria": {
                "schemaVersion": 1,
                "filterCondition": "All",
                "filters": [{ "field": title, "operator": "Contains", "value": "checkout" }],
            },
            "whenToPage": "Working Hours",
            "workingHoursTimezone": "Europe/London",
            "aiHoldTimeInMinutes": 20,
            "pageAs": "Observers",
        });
        let is_said_by = |rule: &Value| {
            for (field, value) in said.as_object().into_iter().flatten() {
                assert_eq!(&rule[field], value, "{kind} {field}: {rule}");
            }
            let open = &rule["workingHours"]["value"]["dayRestrictionTimes"];
            assert_eq!(open, &hours, "{kind}: {rule}");
        };
        let mut rule = said.clone();
        rule["name"] = json!("Checkout, in working hours");
        rule["workingHours"] = json!({
            "_type": "RestrictionTimes",
            "value": {
                "restrictionType": "Daily",
                "dayRestrictionTimes": hours,
                "weeklyRestrictionTimes": [],
            },
        });
        std::fs::write(&file, rule.to_string())?;
        let made = printed(&server, &[kind, "create", "--file", &path]).await?;
        let id = made["_id"].as_str().ok_or("the new rule's ID")?;

        for list in [&[kind, "list"][..], &[kind, "list", "--all"]] {
            let listed = printed(&server, list).await?;
            assert_eq!(listed.as_array().map(Vec::len), Some(1), "{listed}");
            is_said_by(&listed[0]);
        }
        let read = printed(&server, &[kind, "get", id]).await?;
        is_said_by(&read);

        // The file somebody keeps of it: what was printed, but for what OneUptime writes.
        let resource = find_resource(&catalog, kind).ok_or(kind)?;
        let mut kept = Map::new();
        for field in describe_fields(resource) {
            if field.create {
                kept.insert(field.name.clone(), read[&field.name].clone());
            }
        }
        kept.insert("name".to_string(), json!("The copy"));
        std::fs::write(&file, Value::Object(kept).to_string())?;
        let copy = printed(&server, &[kind, "create", "--file", &path]).await?;
        let copy = copy["_id"].as_str().ok_or("the copy's ID")?;
        is_said_by(&printed(&server, &[kind, "get", copy]).await?);
    }
    Ok(())
}

/// Who last changed a record, and when: a list has every field the key may read.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_says_who_last_changed_a_record() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    // INC-2 was last changed by Ada in the Dashboard, INC-3 by this key.
    server
        .run_sql(&format!(
            r#"UPDATE "Incident" SET "lastModifiedAt" = now(), "lastModifiedByActorType" = 'User',
                 "lastModifiedByActorId" = '{ADA_ID}', "lastModifiedByUserId" = '{ADA_ID}'
               WHERE "_id" = '{INCIDENT_2}'"#
        ))
        .await?;
    let title = r#"{"title":"Login failed for everybody"}"#;
    let out = server
        .cli(&["incident", "update", INCIDENT_3, "--data", title])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");

    let listed = printed(&server, &["incident", "list"]).await?;
    let incident = |id: &str| {
        listed
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["_id"] == id))
            .ok_or("the incident is listed")
    };
    let by_ada = incident(INCIDENT_2)?;
    assert_eq!(by_ada["lastModifiedByActorType"], "User", "{by_ada}");
    assert_eq!(by_ada["lastModifiedByUser"]["_id"], ADA_ID, "{by_ada}");
    assert!(by_ada["lastModifiedAt"]["value"].is_string(), "{by_ada}");
    assert_eq!(by_ada["version"], 1, "{by_ada}");
    let by_key = incident(INCIDENT_3)?;
    assert_eq!(by_key["lastModifiedByActorType"], "ApiKey", "{by_key}");
    Ok(())
}

/// The server's own rule of who reads a field is the measure: a list asks for every field it
/// opens to a key but the secrets, and for none it opens to nobody.
#[test]
fn a_list_asks_for_what_the_server_lets_a_key_read() {
    let read = DatabaseRequestType::Read;
    for resource in build_resource_catalog() {
        let is_listed = resource.operations.iter().any(|op| op == "list");
        let Some(table) = resource.pg_table.filter(|_| is_listed) else {
            continue;
        };
        let select = default_select_for(&resource);
        for field in model_fields(table) {
            let (readers, is_secret) = match field {
                ModelField::Column(column) => (
                    effective_column_permissions(table, column, read),
                    column.holds_a_secret(),
                ),
                ModelField::Relation(relation) => {
                    (effective_relation_permissions(table, relation, read), false)
                }
            };
            let is_open = !readers.is_empty() && readers != ["CurrentUser"];
            assert_eq!(
                select.get(field.name()).is_some(),
                is_open && !is_secret,
                "{} {}",
                resource.name,
                field.name()
            );
        }
    }
}
