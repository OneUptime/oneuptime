//! Whom an owner rule tells that they own a record now: those it brings, as its Notify Owners
//! says, whatever other rules match.

use crate::incidents_rules_maintenance_pg::{insert_monitor, on_a_deep_stack, TestResult};
use crate::rule_entries_pg::{key_of, World};
use crate::rule_patterns_pg::row;
use crate::who_is_told_pg::add_record_rule;
use chrono::{Duration, Utc};
use ou_domain_incidents::rules::{load_rule_subject, plan_owner_rules_for_subject, RuleRecordKind};
use serde_json::json;
use std::collections::BTreeMap;
use uuid::Uuid;

/// The owners of a record, and whether each is told.
async fn owners(w: &World, kind: &str, record: Uuid) -> TestResult<BTreeMap<Uuid, bool>> {
    let key = key_of(kind);
    let sql = format!(
        r#"SELECT "userId", NOT "isOwnerNotified" FROM "{kind}OwnerUser" WHERE "{key}Id" = $1
           UNION ALL
           SELECT "teamId", NOT "isOwnerNotified" FROM "{kind}OwnerTeam" WHERE "{key}Id" = $1"#
    );
    let rows: Vec<(Uuid, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(record)
        .fetch_all(&w.pool)
        .await?;
    let how_many = rows.len();
    let owners = BTreeMap::from_iter(rows);
    assert_eq!(owners.len(), how_many, "{kind}: an owner is added once");
    Ok(owners)
}

#[test]
fn a_silent_rule_adds_its_owners_silently_whatever_else_matches_pg() -> TestResult {
    on_a_deep_stack(a_silent_rule_adds_its_owners_silently_whatever_else_matches)
}

async fn a_silent_rule_adds_its_owners_silently_whatever_else_matches() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let project = Some(&w.p.project_id);
    let status = w.p.mon_status_op;
    let monitor = insert_monitor(&w.pool, w.p.project_id, "Checkout API", status).await?;
    let service = json!({ "serviceColor": "#ff0000" });
    let service = row(&w.pool, "Service", project, service).await?;
    // Alice owns the monitor, Bob and the team "SRE" the service, and the team "Ops" both.
    let (alice, bob, sre, ops) = (w.p.user_a, w.p.user_b, w.p.team_id, w.ops);
    for (table, (resource, id), (column, owner)) in [
        (
            "MonitorOwnerUser",
            ("monitorId", monitor),
            ("userId", alice),
        ),
        ("MonitorOwnerTeam", ("monitorId", monitor), ("teamId", ops)),
        ("ServiceOwnerUser", ("serviceId", service), ("userId", bob)),
        ("ServiceOwnerTeam", ("serviceId", service), ("teamId", ops)),
        ("ServiceOwnerTeam", ("serviceId", service), ("teamId", sre)),
    ] {
        let owns = json!({ resource: id, column: owner });
        row(&w.pool, table, project, owns).await?;
    }

    // The rule that tells is asked first, or last.
    for (kind, rules_of, is_silent_first) in [
        ("Incident", RuleRecordKind::Incident, false),
        ("Alert", RuleRecordKind::Alert, true),
        (
            "ScheduledMaintenance",
            RuleRecordKind::ScheduledMaintenance,
            false,
        ),
    ] {
        let mut rules = [
            ("Monitors", "inheritOwnersFromMonitors", "TRUE"),
            ("Services", "inheritOwnersFromServices", "FALSE"),
        ];
        if is_silent_first {
            rules.reverse();
        }
        let table = format!("{kind}OwnerRule");
        for (name, inherits, tells) in rules {
            let columns = [(inherits, "TRUE"), ("notifyOwners", tells)];
            add_record_rule(&w.pool, &table, w.p.project_id, name, &columns).await?;
        }

        let mut record = json!({
            "projectId": w.p.project_id,
            "title": "Checkout is down",
            "services": [{ "_id": service }],
        });
        match rules_of {
            RuleRecordKind::Alert => {
                record["alertSeverityId"] = json!(w.p.alert_sev_high);
                record["monitorId"] = json!(monitor);
            }
            RuleRecordKind::Incident => {
                record["incidentSeverityId"] = json!(w.p.sev_high);
                record["monitors"] = json!([{ "_id": monitor }]);
            }
            _ => {
                record["startsAt"] = json!(Utc::now() + Duration::hours(1));
                record["endsAt"] = json!(Utc::now() + Duration::hours(2));
                record["monitors"] = json!([{ "_id": monitor }]);
            }
        }
        let record = w.create(kind, record, json!({})).await?;
        assert_eq!(
            owners(&w, kind, record).await?,
            BTreeMap::from([(alice, true), (ops, true), (bob, false), (sre, false)]),
            "{kind}"
        );

        // What the create form's preview says of each rule is what its owners meet with.
        let project_id = w.p.project_id;
        let subject = load_rule_subject(&w.pool, rules_of, project_id, record).await?;
        let subject = subject.ok_or("no record")?;
        let plan = plan_owner_rules_for_subject(&w.pool, rules_of, &subject).await?;
        let rules = plan.entries.iter();
        let says: BTreeMap<&str, (bool, &[Uuid])> = rules
            .map(|rule| (rule.rule_name.as_str(), (rule.notify, &rule.user_ids[..])))
            .collect();
        assert_eq!(
            says,
            BTreeMap::from([
                ("Monitors", (true, &[alice][..])),
                ("Services", (false, &[bob][..])),
            ]),
            "{kind}"
        );
    }
    Ok(())
}
