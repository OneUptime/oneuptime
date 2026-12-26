//! What an incident and an alert say when OneUptime resolved them because their monitor is not
//! checked any more, or lost the criteria that opened them, on PostgreSQL with the hooks the
//! server has (Node's `MonitorTurnedOff` and `MonitorCriteriaReplaced`).

use crate::gone_connections::{connections, monitor, Retail, READ_AGE};
use crate::support::{keyless, TestResult};
use ou_db_pg::{InteractionProps, UpdateBy, UserType};
use ou_testkit::or_skip;
use serde_json::{json, Value};

/// A name that would be bold text and a link where it is placed as it is, and how it is shown.
const NAME: &str = "**x** [y](https://example.com)";
const SHOWN: &str = r"**\*\*x\*\* \[y\](https://example.com)**";

/// Steps with one criteria, which opened the alert and the incident `itself` and now has
/// neither, or with none.
fn steps(is_criteria_kept: bool) -> Value {
    let kept = json!({ "_type": "MonitorCriteriaInstance", "value": {
        "id": "itself", "filterCondition": "All", "filters": [], "alerts": [], "incidents": [],
    } });
    let criteria: Vec<Value> = is_criteria_kept.then_some(kept).into_iter().collect();
    json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "_type": "MonitorStep", "value": {
            "id": "step",
            "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": criteria,
            } },
        } },
    ] } })
}

/// Turning a monitor's monitoring off, archiving it, and taking the criteria off it or the alert
/// and the incident out of its criteria each resolve what the monitor had open and would have
/// resolved itself. The timeline and the feed of the alert and of the incident say what was
/// done, by whom where a person did it, and that nothing checked whether the problem is over.
#[tokio::test]
async fn what_a_monitor_left_open_says_who_did_it_and_that_nobody_checked() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let retail = Retail::on(&db, pool).await?;
    let mut conn = keyless(&db).await?;
    let olive = format!(
        "[Olive](http://localhost/dashboard/{}/users/{})",
        retail.project, retail.olive
    );
    let api_key = || InteractionProps {
        user_id: None,
        user_type: UserType::Api,
        ..retail.olive()
    };
    let one_uptime = || InteractionProps {
        tenant_id: Some(retail.project.to_string()),
        ..InteractionProps::root()
    };
    let unchecked = "nothing checks the monitor while";
    let no_criteria = "nothing can resolve it now that";
    let opens_again = "while the problem is still there, a new {noun} is opened.";
    let checks_again = "If the problem is still there and the monitor's criteria still check for it, they open a new {noun}.";
    let cases = [
        (
            json!({ "disableActiveMonitoring": true }),
            format!("{olive} turned off monitoring for the monitor {SHOWN}."),
            format!("Monitoring was turned off for the monitor {SHOWN}."),
            format!("{unchecked} its monitoring is off"),
            format!("If monitoring is turned back on {opens_again}"),
        ),
        (
            json!({ "isArchived": true }),
            format!("{olive} archived the monitor {SHOWN}."),
            format!("The monitor {SHOWN} was archived."),
            format!("{unchecked} it is archived"),
            format!("If the monitor is unarchived {opens_again}"),
        ),
        (
            json!({ "monitorSteps": steps(false) }),
            format!("{olive} changed the criteria of the monitor {SHOWN} and removed the ones that opened this {{noun}}."),
            format!("The criteria of the monitor {SHOWN} were changed, and the ones that opened this {{noun}} were removed."),
            format!("{no_criteria} those criteria are gone"),
            checks_again.to_string(),
        ),
        (
            json!({ "monitorSteps": steps(true) }),
            format!("{olive} changed the criteria of the monitor {SHOWN} and took this {{noun}} out of the criteria that opened it."),
            format!("The criteria of the monitor {SHOWN} were changed, and this {{noun}} was taken out of the criteria that opened it."),
            format!("{no_criteria} its criteria no longer has it"),
            checks_again.to_string(),
        ),
    ];
    for (change, by_olive, by_nobody, why, next) in &cases {
        for (who, what) in [
            (retail.olive(), by_olive),
            (api_key(), by_nobody),
            (one_uptime(), by_nobody),
        ] {
            let watching = monitor(&mut conn, retail.project, READ_AGE, &[retail.kiosks]).await?;
            sqlx::query(
                r#"UPDATE "Monitor" SET "name" = $2, "monitorType" = 'Manual' WHERE "_id" = $1"#,
            )
            .bind(watching.monitor)
            .bind(NAME)
            .execute(&mut conn)
            .await?;
            let change = change.as_object().cloned().ok_or("a change")?;
            let update = UpdateBy::by_id(watching.monitor, change, who);
            retail
                .service
                .update_by(connections("Monitor")?, update)
                .await?;

            for (table, record) in [("Alert", watching.alert), ("Incident", watching.incident)] {
                let noun = table.to_lowercase();
                let says = format!("{what} This {noun} was set to resolve on its own once the monitor recovered, and {why}, so it was resolved now. {next}")
                    .replace("{noun}", &noun);
                assert_eq!(
                    retail.resolved(table, record).await?,
                    std::slice::from_ref(&says)
                );
                let feed: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    r#"SELECT "moreInformationInMarkdown" FROM "{table}Feed"
                       WHERE "{noun}Id" = $1 AND "moreInformationInMarkdown" IS NOT NULL"#
                )))
                .bind(record)
                .fetch_all(&mut conn)
                .await?;
                assert_eq!(feed, [format!("**Cause:**\n\n{says}")]);
            }
            assert!(retail
                .resolved("Alert", watching.kept_alert)
                .await?
                .is_empty());
        }
    }
    Ok(())
}
