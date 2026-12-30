//! What is checked of a write as Node's services checked it: an LLM budget and price, a
//! service's AI note, an email rollup setting, a pin on a session recording, a status page's
//! lists, an SLO rule's patterns, and a runbook's rules and variables.

use crate::support::{bad_data, refusal, Api, TestResult};
use http::StatusCode;
use ou_db_pg::{find_table, relation_id, DbError, DeleteBy, UpdateBy};
use ou_model_hooks::email_rollup::ROLLUP_SETTING_EXISTS_MESSAGE;
use ou_model_hooks::llm_costs::{BUDGET_PROBLEM, SPEND_SOURCE_PROBLEM};
use ou_model_hooks::runbook_variable::{
    NAME_RULE, NEEDS_A_VALUE, NOT_A_SECRET, SECRET_IN_VALUE, SECRET_NEEDS_A_VALUE,
};
use ou_model_hooks::service_ai_note::EMPTY_NOTE_PROBLEM;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// A budget is a number above zero, however the form sends it, and one that counts provider
/// accounts is for no service.
#[tokio::test]
async fn a_daily_ai_budget_is_a_number_and_counts_one_spend() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let service = api
        .written("Service", json!({ "name": "Checkout", "slug": "checkout" }))
        .await?;
    let path = "llm-cost-budget";
    let budget = api
        .added(
            path,
            json!({ "name": "Checkout", "dailyBudgetInUSD": "100", "serviceId": service }),
        )
        .await?;
    let table = "LlmCostBudget";
    assert_eq!(
        api.saved(table, budget, "dailyBudgetInUSD").await?,
        json!(100)
    );
    for (refused, problem) in [
        (
            json!({ "name": "None", "dailyBudgetInUSD": "0" }),
            BUDGET_PROBLEM,
        ),
        (
            json!({ "name": "Bills", "dailyBudgetInUSD": 5, "spendSource": "bills" }),
            SPEND_SOURCE_PROBLEM,
        ),
    ] {
        let answer = api.add(path, refused).await?;
        assert_eq!(refusal(&answer), bad_data(problem), "{answer:?}");
    }
    let answer = api
        .edit(path, budget, json!({ "dailyBudgetInUSD": "-1" }))
        .await?;
    assert_eq!(refusal(&answer), bad_data(BUDGET_PROBLEM), "{answer:?}");
    // Switched to provider accounts, by a form that still sends the service.
    let answer = api
        .edit(
            path,
            budget,
            json!({ "spendSource": "providers", "serviceId": service }),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
    assert_eq!(api.saved(table, budget, "serviceId").await?, json!(null));
    Ok(())
}

/// A model has one price in a project, matched in lower case, and 0 is a price.
#[tokio::test]
async fn a_model_prefix_has_one_price() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let path = "llm-model-price";
    let price = |prefix: &str, input: Value, output: Value| {
        json!({
            "modelPrefix": prefix,
            "inputPricePerMillionTokensInUSD": input,
            "outputPricePerMillionTokensInUSD": output,
        })
    };
    let embeddings = api
        .added(path, price(" Text-Embedding-3 ", json!("0.02"), json!("0")))
        .await?;
    let table = "LlmModelPrice";
    assert_eq!(
        api.saved(table, embeddings, "modelPrefix").await?,
        json!("text-embedding-3")
    );
    assert_eq!(
        api.saved(table, embeddings, "outputPricePerMillionTokensInUSD")
            .await?,
        json!(0)
    );
    let taken =
        r#"A price for the model prefix "text-embedding-3" already exists in this project."#;
    for (refused, problem) in [
        (price("TEXT-embedding-3", json!(1), json!(1)), taken),
        (
            price(" ", json!(1), json!(1)),
            "Model prefix is required and cannot be empty.",
        ),
        (
            price("gpt-4o", json!(-1), json!(1)),
            "Input price must be a number greater than or equal to 0.",
        ),
    ] {
        let answer = api.add(path, refused).await?;
        assert_eq!(refusal(&answer), bad_data(problem), "{answer:?}");
    }
    let other = api.added(path, price("gpt-4o", json!(1), json!(2))).await?;
    let answer = api
        .edit(path, other, json!({ "modelPrefix": "Text-Embedding-3" }))
        .await?;
    assert_eq!(refusal(&answer), bad_data(taken), "{answer:?}");
    // Its own prefix, sent again by the form.
    let answer = api
        .edit(
            path,
            other,
            json!({ "modelPrefix": "GPT-4o", "outputPricePerMillionTokensInUSD": "3" }),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
    assert_eq!(
        api.saved(table, other, "outputPricePerMillionTokensInUSD")
            .await?,
        json!(3)
    );
    Ok(())
}

/// A service's note to OneUptime AI is some words, kept without the white space around them.
#[tokio::test]
async fn a_services_ai_note_is_some_words() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let service = api
        .written("Service", json!({ "name": "Checkout", "slug": "checkout" }))
        .await?;
    let path = "service-ai-note";
    let answer = api
        .add(path, json!({ "serviceId": service, "note": "   " }))
        .await?;
    assert_eq!(refusal(&answer), bad_data(EMPTY_NOTE_PROBLEM), "{answer:?}");
    let note = api
        .added(
            path,
            json!({ "serviceId": service, "note": "  Restart the worker, never the database.\n" }),
        )
        .await?;
    assert_eq!(
        api.saved("ServiceAINote", note, "note").await?,
        json!("Restart the worker, never the database.")
    );
    let answer = api
        .edit(path, note, json!({ "note": "x".repeat(2001) }))
        .await?;
    assert_eq!(
        refusal(&answer),
        bad_data("A note can be at most 2000 characters, and this one is 2001. Shorten it, or write it as two notes."),
        "{answer:?}"
    );
    Ok(())
}

/// A person has one email rollup setting a project: a double click on the switch adds none.
#[tokio::test]
async fn a_person_has_one_email_rollup_setting_a_project() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let path = "user-notification-email-rollup-setting";
    let setting = json!({ "userId": api.owner, "isEnabled": false });
    api.added(path, setting.clone()).await?;
    let answer = api.add(path, setting).await?;
    assert_eq!(
        refusal(&answer),
        bad_data(ROLLUP_SETTING_EXISTS_MESSAGE),
        "{answer:?}"
    );
    Ok(())
}

/// A recording pinned twice is pinned: the second pin is answered with the first. The pin is
/// the requester's, and does not say itself that its recording was copied.
#[tokio::test]
async fn pinning_a_recording_again_answers_with_its_pin() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let application = api.rum_application().await?;
    let path = "rum-session-pin";
    let pin = |reason: &str| {
        json!({
            "rumApplicationId": application,
            "sessionId": "0123456789abcdef0123456789abcdef",
            "reason": reason,
        })
    };
    let first = api.added(path, pin("Checkout froze")).await?;
    assert_eq!(
        api.saved("RumSessionPin", first, "pinnedByUserId").await?,
        json!(api.owner)
    );
    assert_eq!(
        api.saved("RumSessionPin", first, "materializedAt").await?,
        json!(null)
    );
    let again = api.added(path, pin("Found from the incident")).await?;
    assert_eq!(again, first);
    assert_eq!(
        api.saved("RumSessionPin", first, "reason").await?,
        json!("Checkout froze")
    );
    let pins: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RumSessionPin""#)
        .fetch_one(&api.pool)
        .await?;
    assert_eq!(pins, 1);
    let answer = api
        .add(path, json!({ "rumApplicationId": application }))
        .await?;
    assert_eq!(
        refusal(&answer),
        bad_data("sessionId is required"),
        "{answer:?}"
    );
    Ok(())
}

/// A recording that is pinned until a day, and pinned again for longer, is kept for longer: the
/// one pin it has gets the later end, or none. A shorter one leaves it as it is.
#[tokio::test]
async fn pinning_a_recording_for_longer_moves_the_end_of_its_pin() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let application = api.rum_application().await?;
    let path = "rum-session-pin";
    let until = |end: Value| {
        json!({
            "rumApplicationId": application,
            "sessionId": "0123456789abcdef0123456789abcdef",
            "expiresAt": end,
        })
    };
    let pin = api
        .added(path, until(json!("2099-01-31T00:00:00.000Z")))
        .await?;
    for (asked, ends_at) in [
        (json!("2099-01-01T00:00:00.000Z"), Some("2099-01-31")),
        (
            json!({ "_type": "DateTime", "value": "2099-06-30T00:00:00.000Z" }),
            Some("2099-06-30"),
        ),
        (json!(null), None),
        (json!("2099-12-31T00:00:00.000Z"), None),
    ] {
        let (status, answer) = api.add(path, until(asked.clone())).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            relation_id::read(&answer["_id"]),
            Some(pin.to_string()),
            "{asked}: {answer}"
        );
        let day = |end: &Value| {
            let end = end.get("value").unwrap_or(end);
            end.as_str()
                .and_then(|end| end.split('T').next())
                .map(str::to_string)
        };
        let ends_at = ends_at.map(str::to_string);
        assert_eq!(day(&answer["expiresAt"]), ends_at, "{asked}: {answer}");
        let saved = api.saved("RumSessionPin", pin, "expiresAt").await?;
        assert_eq!(day(&saved), ends_at, "{asked}");
    }
    Ok(())
}

/// A status page's header links and bar color rules go one at a time, by their id: a
/// workflow's delete of many does not empty the list.
#[tokio::test]
async fn a_status_pages_lists_are_deleted_from_by_id() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let page = api
        .written("StatusPage", json!({ "name": "Public", "slug": "public" }))
        .await?;
    for (table, path, entry, needs_an_id) in [
        (
            "StatusPageHeaderLink",
            "status-page-header-link",
            json!({ "statusPageId": page, "title": "Home", "link": "https://example.com" }),
            "_id should be present when deleting status page header link. Please try the delete with objectId",
        ),
        (
            "StatusPageFooterLink",
            "status-page-footer-link",
            json!({ "statusPageId": page, "title": "Docs", "link": "https://example.com/docs" }),
            "_id should be present when deleting status page footer link. Please try the delete with objectId",
        ),
        (
            "StatusPageHistoryChartBarColorRule",
            "status-page-history-chart-bar-color-rule",
            json!({ "statusPageId": page, "uptimePercentGreaterThanOrEqualTo": 0, "barColor": { "_type": "Color", "value": "#ff0000" } }),
            "_id should be present when deleting status page resource. Please try the delete with objectId",
        ),
    ] {
        let first = api.added(path, entry.clone()).await?;
        let second = api.added(path, entry).await?;
        let of_the_page = Map::from_iter([("statusPageId".to_string(), json!(page))]);
        let descriptor = find_table(table).ok_or("no such table")?;
        let refused = api
            .service
            .delete_by(descriptor, DeleteBy::new(of_the_page, api.as_owner()))
            .await;
        assert_eq!(
            refused,
            Err(DbError::BadData(needs_an_id.to_string())),
            "{table}"
        );
        let answer = api.remove(path, first).await?;
        assert_eq!(answer.0, StatusCode::OK, "{table}: {answer:?}");
        let left = sqlx::AssertSqlSafe(format!(r#"SELECT "_id" FROM "{table}""#));
        let left: Vec<Uuid> = sqlx::query_scalar(left).fetch_all(&api.pool).await?;
        assert_eq!(left, [second], "{table}");
    }
    Ok(())
}

/// An SLO label or owner rule whose pattern can never match is refused while its form is open.
#[tokio::test]
async fn an_slo_rules_patterns_can_match() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let label = api
        .written(
            "Label",
            json!({ "name": "Payments", "slug": "payments", "color": "#ff0000" }),
        )
        .await?;
    let team = api
        .written("Team", json!({ "name": "Payments", "slug": "payments" }))
        .await?;
    let adds = [
        (
            "service-level-objective-label-rule",
            json!({ "labelsToAdd": [label] }),
        ),
        (
            "service-level-objective-owner-rule",
            json!({ "ownerTeams": [team] }),
        ),
    ];
    for (path, adds) in adds {
        let rule = |pattern: &str| {
            let mut rule = json!({
                "name": "Checkout",
                "serviceLevelObjectiveNamePattern": pattern,
            });
            if let (Some(rule), Some(adds)) = (rule.as_object_mut(), adds.as_object()) {
                rule.extend(adds.clone());
            }
            rule
        };
        let answer = api.add(path, rule("checkout-(01")).await?;
        assert_eq!(
            refusal(&answer),
            bad_data("SLO Name Pattern \"checkout-(01\" is not a valid regular expression, and contains no '*' wildcard to fall back on, so it would never match an SLO. Use a regex such as checkout-.* or a wildcard such as *checkout*."),
            "{answer:?}"
        );
        let saved = api.added(path, rule("*checkout*")).await?;
        let answer = api
            .edit(
                path,
                saved,
                json!({ "serviceLevelObjectiveDescriptionPattern": "(a)\\1" }),
            )
            .await?;
        assert_eq!(answer.0, StatusCode::BAD_REQUEST, "{answer:?}");
        assert!(
            refusal(&answer)
                .1
                .starts_with("SLO Description Pattern \"(a)\\1\" cannot run: it refers back to"),
            "{answer:?}"
        );
    }
    Ok(())
}

/// A runbook rule matches on its own trigger's criteria only, when it is made and when it is
/// edited.
#[tokio::test]
async fn a_runbook_rule_asks_only_for_its_triggers_criteria() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let severity =
        |name: &str| json!({ "name": name, "slug": name, "color": "#ff0000", "order": 1 });
    let incident_severity = api.written("IncidentSeverity", severity("p1")).await?;
    let alert_severity = api.written("AlertSeverity", severity("high")).await?;
    let path = "runbook-rule";
    let only_by_alerts = "Alert Severities can only be used by alert runbook rules.";
    let answer = api
        .add(
            path,
            json!({ "name": "Restart", "triggerEntityType": "Incident", "alertSeverities": [alert_severity] }),
        )
        .await?;
    assert_eq!(refusal(&answer), bad_data(only_by_alerts), "{answer:?}");
    let rule = api
        .added(
            path,
            json!({ "name": "Restart", "triggerEntityType": "Incident", "incidentSeverities": [incident_severity] }),
        )
        .await?;
    let answer = api
        .edit(path, rule, json!({ "alertSeverities": [alert_severity] }))
        .await?;
    assert_eq!(refusal(&answer), bad_data(only_by_alerts), "{answer:?}");
    let answer = api
        .edit(path, rule, json!({ "titlePattern": "checkout" }))
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
    Ok(())
}

/// A runbook variable has a name steps can write and one value, and stays the secret or the
/// plain one it was made as.
#[tokio::test]
async fn a_runbook_variable_is_one_a_step_can_use() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let path = "runbook-variable";
    let table = "RunbookVariable";
    for (refused, problem) in [
        (json!({ "name": "db host", "value": "x" }), NAME_RULE),
        (json!({ "name": "HOST", "value": " " }), NEEDS_A_VALUE),
        (
            json!({ "name": "HOST", "value": "x", "secretValue": "y" }),
            NOT_A_SECRET,
        ),
        (
            json!({ "name": "KEY", "isSecret": true, "value": "x" }),
            SECRET_IN_VALUE,
        ),
        (
            json!({ "name": "KEY", "isSecret": true }),
            SECRET_NEEDS_A_VALUE,
        ),
    ] {
        let answer = api.add(path, refused).await?;
        assert_eq!(refusal(&answer), bad_data(problem), "{answer:?}");
    }
    let runner = |name: &str| json!({ "name": name, "slug": name, "key": uuid::Uuid::new_v4() });
    let agent = api
        .written("Runner", runner("kubernetes-agent/prod"))
        .await?;
    let own = api.written("Runner", runner("ci")).await?;

    // A plain variable reaches every Runner: who may use it is left out.
    let host = api
        .added(
            path,
            json!({ "name": " HOST ", "value": "db.internal", "secretValue": "", "runners": [own], "isAvailableToGlobalRunners": true }),
        )
        .await?;
    assert_eq!(api.saved(table, host, "name").await?, json!("HOST"));
    assert_eq!(
        api.saved(table, host, "isAvailableToGlobalRunners").await?,
        json!(false)
    );
    // A secret goes to the project's own Runners, never to the Kubernetes agent's.
    let secret = |name: &str, runner: uuid::Uuid| json!({ "name": name, "isSecret": true, "secretValue": "s3cret", "runners": [runner] });
    let answer = api.add(path, secret("KEY", agent)).await?;
    assert_eq!(answer.0, StatusCode::BAD_REQUEST, "{answer:?}");
    assert!(
        refusal(&answer).1.starts_with(
            "Runner \"kubernetes-agent/prod\" is the in-cluster Runner the Kubernetes agent chart installed."
        ),
        "{answer:?}"
    );
    let key = api.added(path, secret("KEY", own)).await?;

    // What it is does not change, and neither takes the other's name.
    let answer = api.edit(path, host, json!({ "isSecret": true })).await?;
    assert_eq!(
        refusal(&answer),
        bad_data("\"HOST\" is not a secret, and whether a variable is a secret cannot be changed. Make a new variable with the same name instead: steps name variables by name, so they keep working."),
        "{answer:?}"
    );
    let answer = api.edit(path, key, json!({ "name": "host" })).await?;
    assert_eq!(
        refusal(&answer),
        bad_data("A global variable named \"host\" already exists in this project. Global variable names must be unique."),
        "{answer:?}"
    );
    assert_eq!(answer.1["refusalCode"], json!("name_taken"), "{answer:?}");
    // The edit form shows no secret: one left empty keeps it.
    let before = api.saved(table, key, "secretValue").await?;
    let answer = api
        .edit(
            path,
            key,
            json!({ "name": "SSH_KEY", "isSecret": true, "value": "", "secretValue": "" }),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
    assert_eq!(api.saved(table, key, "secretValue").await?, before);
    assert_eq!(api.saved(table, key, "name").await?, json!("SSH_KEY"));

    // An update of many names none of them the same.
    let descriptor = find_table(table).ok_or("no such table")?;
    let renamed = api
        .service
        .update_by(
            descriptor,
            UpdateBy::new(
                Map::from_iter([("projectId".to_string(), json!(api.project))]),
                Map::from_iter([("name".to_string(), json!("ONE"))]),
                api.as_owner(),
            ),
        )
        .await;
    assert_eq!(
        renamed,
        Err(DbError::BadData(
            "Cannot rename 2 runbook variables to \"ONE\" at once. Variable names must be unique."
                .to_string()
        ))
    );
    Ok(())
}
