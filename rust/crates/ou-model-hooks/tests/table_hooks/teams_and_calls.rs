//! What a team's compliance rule is held to, and the incoming calls' own bookkeeping: a call's
//! step is filed under the policy whose number took the call, and a policy's older
//! single-number columns hold the first of its numbers.

use crate::support::{bad_data, refusal, Api, TestResult};
use http::StatusCode;
use ou_db_pg::{find_table, InteractionProps};
use ou_model_hooks::team_compliance::{DUPLICATE_RULE, SEVERITIES_DELETED};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const RULES: &str = "team-compliance-setting";

/// A team keeps no two rules that check the same thing, each rule carries only its own type's
/// options, and one whose severities are gone is not turned on as it is.
#[tokio::test]
async fn a_teams_compliance_rules_each_check_one_thing() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let team = api
        .written("Team", json!({ "name": "Payments", "slug": "payments" }))
        .await?;
    let severity = |table: &'static str, name: &'static str| {
        let row =
            json!({ "name": name, "slug": name.to_lowercase(), "color": "#ef4444", "order": 1 });
        api.written(table, row)
    };
    let critical = severity("IncidentSeverity", "Critical").await?;
    let major = severity("IncidentSeverity", "Major").await?;
    let warning = severity("AlertSeverity", "Warning").await?;
    let table = "TeamComplianceSetting";
    let rule = |rule_type: &str, more: Value| {
        let mut data = json!({ "teamId": team, "ruleType": rule_type, "enabled": true });
        if let (Some(data), Some(more)) = (data.as_object_mut(), more.as_object()) {
            data.extend(more.clone());
        }
        data
    };
    let incidents = "HasIncidentOnCallRules";

    let answer = api.add(RULES, rule("HasAFax", json!({}))).await?;
    assert_eq!(
        refusal(&answer),
        bad_data("\"HasAFax\" is not a compliance rule type."),
        "{answer:?}"
    );

    // Call or text for critical incidents: the channels in one order, the older column the
    // first of them, and an alert severity left out of an incident rule.
    let paged = api
        .added(
            RULES,
            rule(
                incidents,
                json!({
                    "notificationChannels": ["SMS", "Call"],
                    "incidentSeverities": [critical],
                    "alertSeverities": [warning],
                }),
            ),
        )
        .await?;
    assert_eq!(
        api.saved(table, paged, "notificationChannels").await?,
        json!(["Call", "SMS"])
    );
    assert_eq!(
        api.saved(table, paged, "notificationChannel").await?,
        json!("Call")
    );
    let severities_of = |rule: Uuid, join: &'static str| {
        let sql = format!(
            r#"SELECT COUNT(*) FROM "TeamComplianceSetting{join}" WHERE "teamComplianceSettingId" = $1"#
        );
        let pool = api.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql))
                .bind(rule)
                .fetch_one(&pool)
                .await
        }
    };
    assert_eq!(severities_of(paged, "IncidentSeverity").await?, 1);
    assert_eq!(severities_of(paged, "AlertSeverity").await?, 0);

    // The same thing said another way is refused; another severity is another rule.
    let answer = api
        .add(
            RULES,
            rule(
                incidents,
                json!({ "notificationChannels": ["Call", "SMS", "Call"], "incidentSeverities": [critical] }),
            ),
        )
        .await?;
    assert_eq!(refusal(&answer), bad_data(DUPLICATE_RULE), "{answer:?}");
    let other = api
        .added(
            RULES,
            rule(
                incidents,
                json!({ "notificationChannels": ["Call", "SMS"], "incidentSeverities": [major] }),
            ),
        )
        .await?;
    let answer = api
        .edit(RULES, other, json!({ "incidentSeverities": [critical] }))
        .await?;
    assert_eq!(refusal(&answer), bad_data(DUPLICATE_RULE), "{answer:?}");

    // A rule that becomes a method rule keeps none of its options.
    let answer = api
        .edit(
            RULES,
            other,
            json!({ "ruleType": "HasNotificationEmailMethod" }),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
    assert_eq!(
        api.saved(table, other, "notificationChannels").await?,
        json!([])
    );
    assert_eq!(severities_of(other, "IncidentSeverity").await?, 0);

    // A rule its severities' deletion left with nothing to check cannot be turned on until it
    // is given new ones, which takes the mark off - and is no duplicate meanwhile.
    let emptied = api
        .written(
            table,
            json!({
                "teamId": team,
                "ruleType": incidents,
                "enabled": false,
                "options": { "severitiesDeleted": true, "note": "kept" },
            }),
        )
        .await?;
    let answer = api.edit(RULES, emptied, json!({ "enabled": true })).await?;
    assert_eq!(refusal(&answer), bad_data(SEVERITIES_DELETED), "{answer:?}");
    api.added(RULES, rule(incidents, json!({}))).await?;
    let answer = api
        .edit(
            RULES,
            emptied,
            json!({ "enabled": true, "incidentSeverities": [major] }),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
    assert_eq!(
        api.saved(table, emptied, "options").await?,
        json!({ "note": "kept" })
    );
    // Turning a rule off asks nothing.
    let answer = api
        .edit(RULES, emptied, json!({ "enabled": false }))
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
    Ok(())
}

/// An incoming call policy of the project named `name`.
async fn call_policy(api: &Api, name: &str) -> TestResult<Uuid> {
    api.written(
        "IncomingCallPolicy",
        json!({
            "name": name,
            "slug": name.to_lowercase(),
            "isEnabled": true,
            "repeatPolicyIfNoOneAnswers": false,
            "repeatPolicyIfNoOneAnswersTimes": 1,
        }),
    )
    .await
}

/// A step of a call is read with the policy whose number took the call, whatever the write names.
#[tokio::test]
async fn a_calls_step_is_filed_under_the_policy_of_its_call() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let support = call_policy(&api, "Support").await?;
    let sales = call_policy(&api, "Sales").await?;
    let call = api
        .written(
            "IncomingCallLog",
            json!({ "incomingCallPolicyId": support, "status": "Initiated" }),
        )
        .await?;
    let step = api
        .added(
            "incoming-call-log-item",
            json!({ "incomingCallLogId": call, "incomingCallPolicyId": sales, "status": "Ringing" }),
        )
        .await?;
    assert_eq!(
        api.saved("IncomingCallLogItem", step, "incomingCallPolicyId")
            .await?,
        json!(support)
    );
    Ok(())
}

/// The older single-number columns of a policy hold its first number while it has any.
#[tokio::test]
async fn a_policy_shows_the_first_of_its_numbers() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let policy = call_policy(&api, "Support").await?;
    let account = api
        .written(
            "ProjectCallSMSConfig",
            json!({ "name": "Twilio", "slug": "twilio" }),
        )
        .await?;
    let numbers = find_table("IncomingCallPolicyPhoneNumber").ok_or("the table")?;
    let root = InteractionProps::root();
    let mut bought = Vec::new();
    for (number, sid) in [("+15550100001", "PN1"), ("+15550100002", "PN2")] {
        let data: Map<String, Value> = [
            ("projectId", json!(api.project)),
            ("incomingCallPolicyId", json!(policy)),
            ("projectCallSMSConfigId", json!(account)),
            ("phoneNumber", json!(number)),
            ("callProviderPhoneNumberId", json!(sid)),
            ("countryCode", json!("US")),
        ]
        .into_iter()
        .map(|(column, value)| (column.to_string(), value))
        .collect();
        let created = api.service.create(numbers, data, &root, Vec::new()).await?;
        let id = created.record["_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        bought.push(Uuid::parse_str(&id)?);
    }
    let shown = |column: &'static str| api.saved("IncomingCallPolicy", policy, column);
    assert_eq!(shown("routingPhoneNumber").await?, json!("+15550100001"));
    assert_eq!(shown("callProviderPhoneNumberId").await?, json!("PN1"));
    assert_eq!(shown("phoneNumberCountryCode").await?, json!("US"));
    assert_eq!(shown("projectCallSMSConfigId").await?, json!(account));

    api.service
        .delete_one_by_id(numbers, bought[0], false, &root)
        .await?;
    assert_eq!(shown("routingPhoneNumber").await?, json!("+15550100002"));
    // The last one gone, no number is shown, and the account stays for the next.
    api.service
        .delete_one_by_id(numbers, bought[1], false, &root)
        .await?;
    assert_eq!(shown("routingPhoneNumber").await?, json!(null));
    assert_eq!(shown("projectCallSMSConfigId").await?, json!(account));
    Ok(())
}
