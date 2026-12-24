//! A record's feed says which label, owner and on-call rules did something to it, and what
//! (`createRuleExecutedFeedItem` of Node's rule engines): when it is created, when it changes,
//! and when somebody runs a rule by hand. A rule that changed nothing says nothing.

use crate::incidents_rules_maintenance_pg::{
    build_service, id_of, insert_label, insert_monitor, obj, on_a_deep_stack, owner_props,
    seed_project, table, SeededProject, TestResult,
};
use crate::who_is_told_pg::{add_record_rule, link};
use chrono::{Duration, Utc};
use ou_db_pg::{CreateBy, InteractionProps, PgService, UpdateBy};
use ou_domain_incidents::rule_run::{run_pass, RuleAction, RuleRunPass};
use ou_domain_incidents::rules::RuleRecordKind;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// A project whose feeds these tests read.
pub(crate) struct World {
    pub(crate) pool: PgPool,
    pub(crate) service: PgService,
    pub(crate) p: SeededProject,
    /// The label "L".
    pub(crate) label: Uuid,
    /// The team "Ops", which nobody is in.
    pub(crate) ops: Uuid,
    /// The on-call policy "Pol".
    policy: Uuid,
}

impl World {
    pub(crate) async fn new(pool: PgPool) -> TestResult<Self> {
        let p = seed_project(&pool).await?;
        let ops = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Ops', 'ops', NOW(), NOW())"#,
        )
        .bind(ops)
        .bind(p.project_id)
        .execute(&pool)
        .await?;
        let label = insert_label(&pool, p.project_id, "L").await?;
        let mut world = Self {
            service: build_service(&pool)?,
            pool,
            p,
            label,
            ops,
            policy: Uuid::nil(),
        };
        world.policy = world.policy_of(world.p.project_id, "Pol").await?;
        Ok(world)
    }

    async fn policy_of(&self, project: Uuid, name: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("p-{}", id.simple()))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A rule of `kind`'s records that names `what` in its list `list`: `("Label",
    /// "LabelToAdd", "labelId")`, `("Owner", "OwnerTeam", "teamId")`.
    pub(crate) async fn rule(
        &self,
        kind: &str,
        (does, list, column): (&str, &str, &str),
        name: &str,
        what: Uuid,
        columns: &[(&str, &str)],
    ) -> TestResult<Uuid> {
        let rules = format!("{kind}{does}Rule");
        let id = add_record_rule(&self.pool, &rules, self.p.project_id, name, columns).await?;
        let key = (rule_key(kind, does), column);
        let table = format!("{rules}{list}");
        link(&self.pool, &table, (&key.0, key.1), (id, what)).await?;
        Ok(id)
    }

    pub(crate) async fn create(
        &self,
        kind: &str,
        record: Value,
        owners: Value,
    ) -> TestResult<Uuid> {
        let mut create_by =
            CreateBy::new(obj(record), owner_props(self.p.user_a, self.p.project_id));
        create_by.misc_data_props = obj(owners);
        let created = self.service.create_with(table(kind)?, create_by).await?;
        id_of(&created.record)
    }

    pub(crate) async fn update(&self, kind: &str, id: Uuid, data: Value) -> TestResult {
        let props = owner_props(self.p.user_a, self.p.project_id);
        let update = UpdateBy::by_id(id, obj(data), props);
        let updated = self.service.update_by(table(kind)?, update).await?;
        assert_eq!(updated, 1);
        Ok(())
    }

    /// What the feed of a record says of its rules since it was last read, by kind of rule.
    async fn news(&self, kind: &str, id: Uuid) -> TestResult<Vec<(String, String)>> {
        let key = key_of(kind);
        let sql = format!(
            r#"WITH new AS (
                   DELETE FROM "{kind}Feed"
                   WHERE "{key}Id" = $1 AND "{key}FeedEventType" LIKE '%RuleExecuted'
                   RETURNING "{key}FeedEventType" AS said, "feedInfoInMarkdown" AS markdown,
                             "displayColor"::text AS color)
               SELECT said, markdown, color FROM new ORDER BY said, markdown"#
        );
        let rows: Vec<(String, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_all(&self.pool)
            .await?;
        assert!(
            rows.iter().all(|(.., color)| color.contains("#6366f1")),
            "{rows:?}"
        );
        let rows = rows.into_iter();
        Ok(rows.map(|(said, markdown, _)| (said, markdown)).collect())
    }
}

/// "incidentEpisode" of "IncidentEpisode".
pub(crate) fn key_of(kind: &str) -> String {
    let (first, rest) = kind.split_at(1);
    format!("{}{rest}", first.to_lowercase())
}

pub(crate) fn rule_key(kind: &str, does: &str) -> String {
    format!("{}{does}RuleId", key_of(kind))
}

const LABEL: (&str, &str, &str) = ("Label", "LabelToAdd", "labelId");
pub(crate) const OWNER_TEAM: (&str, &str, &str) = ("Owner", "OwnerTeam", "teamId");
const OWNER_USER: (&str, &str, &str) = ("Owner", "OwnerUser", "userId");
const CREATOR_TEAM: (&str, &str, &str) = ("Owner", "CreatorTeam", "teamId");
const ON_CALL: (&str, &str, &str) = ("OnCall", "OnCallDutyPolicy", "onCallDutyPolicyId");

fn said(entries: &[(&str, &str)]) -> Vec<(String, String)> {
    let entries = entries.iter();
    entries
        .map(|(kind, markdown)| ((*kind).to_string(), (*markdown).to_string()))
        .collect()
}

/// Entries of a feed: the kind of each, and its text.
type Entries = &'static [(&'static str, &'static str)];

/// The entries the Node server wrote for one record of each kind, with one rule of each kind.
const OF_EACH_KIND: [(&str, &str, Entries); 5] = [
    (
        "Incident",
        "incident",
        &[
            (
                "LabelRuleExecuted",
                "🏷️ **Incident Label Rule executed:** **Label incident**\n\nAdded the following label to the incident:\n- L",
            ),
            (
                "OnCallRuleExecuted",
                "📞 **Incident On-Call Rule executed:** **OnCall incident**\n\nAttached the following on-call policy to the incident:\n- Pol",
            ),
            (
                "OwnerRuleExecuted",
                "🛡️ **Incident Owner Rule executed:** **Owner incident**\n\nAssigned the following owner to the incident:\n- 👥 Ops",
            ),
        ],
    ),
    (
        "Alert",
        "alert",
        &[
            (
                "LabelRuleExecuted",
                "🏷️ **Alert Label Rule executed:** **Label alert**\n\nAdded the following label to the alert:\n- L",
            ),
            (
                "OnCallRuleExecuted",
                "📞 **Alert On-Call Rule executed:** **OnCall alert**\n\nAttached the following on-call policy to the alert:\n- Pol",
            ),
            (
                "OwnerRuleExecuted",
                "🛡️ **Alert Owner Rule executed:** **Owner alert**\n\nAssigned the following owner to the alert:\n- 👥 Ops",
            ),
        ],
    ),
    (
        "IncidentEpisode",
        "incident episode",
        &[
            (
                "LabelRuleExecuted",
                "🏷️ **Incident Episode Label Rule executed:** **Label incident episode**\n\nAdded the following label to the episode:\n- L",
            ),
            (
                "OnCallRuleExecuted",
                "📞 **Incident Episode On-Call Rule executed:** **OnCall incident episode**\n\nAttached the following on-call policy to the episode:\n- Pol",
            ),
            (
                "OwnerRuleExecuted",
                "🛡️ **Incident Episode Owner Rule executed:** **Owner incident episode**\n\nAssigned the following owner to the episode:\n- 👥 Ops",
            ),
        ],
    ),
    (
        "AlertEpisode",
        "alert episode",
        &[
            (
                "LabelRuleExecuted",
                "🏷️ **Alert Episode Label Rule executed:** **Label alert episode**\n\nAdded the following label to the episode:\n- L",
            ),
            (
                "OnCallRuleExecuted",
                "📞 **Alert Episode On-Call Rule executed:** **OnCall alert episode**\n\nAttached the following on-call policy to the episode:\n- Pol",
            ),
            (
                "OwnerRuleExecuted",
                "🛡️ **Alert Episode Owner Rule executed:** **Owner alert episode**\n\nAssigned the following owner to the episode:\n- 👥 Ops",
            ),
        ],
    ),
    (
        "ScheduledMaintenance",
        "maintenance",
        &[
            (
                "LabelRuleExecuted",
                "🏷️ **Scheduled Maintenance Label Rule executed:** **Label maintenance**\n\nAdded the following label to the event:\n- L",
            ),
            (
                "OwnerRuleExecuted",
                "🛡️ **Scheduled Maintenance Owner Rule executed:** **Owner maintenance**\n\nAssigned the following owner to the event:\n- 👥 Ops",
            ),
        ],
    ),
];

#[test]
fn every_kind_of_record_says_which_rules_did_what_pg() -> TestResult {
    on_a_deep_stack(every_kind_of_record_says_which_rules_did_what)
}

async fn every_kind_of_record_says_which_rules_did_what() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    for (kind, name, expected) in OF_EACH_KIND {
        let has_on_call = kind != "ScheduledMaintenance";
        w.rule(kind, LABEL, &format!("Label {name}"), w.label, &[])
            .await?;
        w.rule(kind, OWNER_TEAM, &format!("Owner {name}"), w.ops, &[])
            .await?;
        if has_on_call {
            w.rule(kind, ON_CALL, &format!("OnCall {name}"), w.policy, &[])
                .await?;
        }
        let mut record = json!({ "projectId": w.p.project_id, "title": "Checkout is down" });
        let severity = match kind {
            "Incident" => Some(("incidentSeverityId", w.p.sev_high)),
            "Alert" => Some(("alertSeverityId", w.p.alert_sev_high)),
            _ => None,
        };
        if let Some((column, severity)) = severity {
            record[column] = json!(severity);
        }
        if !has_on_call {
            record["startsAt"] = json!(Utc::now() + Duration::hours(1));
            record["endsAt"] = json!(Utc::now() + Duration::hours(2));
        }
        let id = w.create(kind, record.clone(), json!({})).await?;
        assert_eq!(w.news(kind, id).await?, said(expected), "{kind}");

        // The same rules match a record that has what they add, and have nothing to say.
        record["labels"] = json!([{ "_id": w.label }]);
        if has_on_call {
            record["onCallDutyPolicies"] = json!([{ "_id": w.policy }]);
        }
        let id = w
            .create(kind, record, json!({ "ownerTeams": [w.ops] }))
            .await?;
        assert_eq!(w.news(kind, id).await?, said(&[]), "{kind}");
    }
    Ok(())
}

#[test]
fn an_incidents_rules_say_where_owners_come_from_and_who_only_observes_pg() -> TestResult {
    on_a_deep_stack(an_incidents_rules_say_where_owners_come_from_and_who_only_observes)
}

async fn an_incidents_rules_say_where_owners_come_from_and_who_only_observes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let monitor =
        insert_monitor(&w.pool, w.p.project_id, "Checkout API", w.p.mon_status_op).await?;
    sqlx::query(
        r#"INSERT INTO "MonitorOwnerUser" ("_id", "version", "projectId", "monitorId", "userId", "isOwnerNotified", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, TRUE, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.p.project_id)
    .bind(monitor)
    .bind(w.p.user_b)
    .execute(&w.pool)
    .await?;
    let stranger = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'cal@example.com', 'Cal Stranger', 'cal', NOW(), NOW())"#,
    )
    .bind(stranger)
    .execute(&w.pool)
    .await?;

    // Oldest first: the feed names the newest first.
    let inherits = [("inheritOwnersFromMonitors", "TRUE")];
    w.rule("Incident", OWNER_TEAM, "Ops owns all", w.ops, &inherits)
        .await?;
    w.rule(
        "Incident",
        CREATOR_TEAM,
        "Who declares it",
        w.p.team_id,
        &[],
    )
    .await?;
    w.rule("Incident", OWNER_USER, "Former colleagues", stranger, &[])
        .await?;
    let other = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Other', 'other', NOW(), NOW())"#,
    )
    .bind(other)
    .execute(&w.pool)
    .await?;
    // A policy of another project is neither put on the incident nor named to its readers.
    let foreign = w.policy_of(other, "Not theirs").await?;
    w.rule("Incident", ON_CALL, "Sev 1", w.policy, &[]).await?;
    w.rule("Incident", ON_CALL, "Borrowed", foreign, &[])
        .await?;
    let leads = w.policy_of(w.p.project_id, "Leads").await?;
    let observes = [("pageAs", "'Observers'")];
    w.rule("Incident", ON_CALL, "Keep leads posted", leads, &observes)
        .await?;

    let record = json!({
        "projectId": w.p.project_id,
        "title": "Checkout is down",
        "incidentSeverityId": w.p.sev_high,
        "monitors": [{ "_id": monitor }],
    });
    let id = w.create("Incident", record, json!({})).await?;
    assert_eq!(
        w.news("Incident", id).await?,
        said(&[
            (
                "OnCallRuleExecuted",
                "📞 **Incident On-Call Rules executed:** **Keep leads posted**, **Sev 1**\n\nAttached the following on-call policy to the incident:\n- Pol\n\nPaging the following on-call policy as observers - kept informed, while the people responding stay on the incident:\n- Leads",
            ),
            (
                "OwnerRuleExecuted",
                "🛡️ **Incident Owner Rules executed:** **Former colleagues**, **Who declares it**, **Ops owns all**\n\nAssigned the following owners to the incident:\n- 👤 Bob\n- 👥 Ops\n- 👥 SRE\n\n_Some owners were inherited from the incident's monitors._\n\n_Some teams were added because the person who declared the incident is a member of them._\n\nDid not assign the following owner to the incident:\n- 👤 Cal Stranger, who is not a member of this project",
            ),
        ])
    );
    let attached: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyId" FROM "IncidentOnCallDutyPolicy" WHERE "incidentId" = $1"#,
    )
    .bind(id)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(attached, [w.policy]);

    // A title that changes has the owner rules look again, and there is nothing new to say: not
    // even that Cal is still nobody's colleague.
    w.update("Incident", id, json!({ "title": "Checkout is slow" }))
        .await?;
    assert_eq!(w.news("Incident", id).await?, said(&[]));
    Ok(())
}

#[test]
fn an_incident_that_changed_says_why_its_rules_did_something_pg() -> TestResult {
    on_a_deep_stack(an_incident_that_changed_says_why_its_rules_did_something)
}

async fn an_incident_that_changed_says_why_its_rules_did_something() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let severity = |does| {
        (
            format!("Incident{does}RuleIncidentSeverity"),
            rule_key("Incident", does),
        )
    };
    for (rule, name, what) in [
        (OWNER_TEAM, "Ops takes Sev 1", w.ops),
        (ON_CALL, "Wake them for Sev 1", w.policy),
    ] {
        let id = w.rule("Incident", rule, name, what, &[]).await?;
        let (table, key) = severity(rule.0);
        let columns = (key.as_str(), "incidentSeverityId");
        link(&w.pool, &table, columns, (id, w.p.sev_high)).await?;
    }
    let record = json!({
        "projectId": w.p.project_id,
        "title": "Checkout is slow",
        "incidentSeverityId": w.p.sev_low,
    });
    let id = w.create("Incident", record, json!({})).await?;
    assert_eq!(w.news("Incident", id).await?, said(&[]));

    let is_worse = json!({ "incidentSeverityId": w.p.sev_high });
    w.update("Incident", id, is_worse.clone()).await?;
    assert_eq!(
        w.news("Incident", id).await?,
        said(&[
            (
                "OnCallRuleExecuted",
                "📞 **Incident On-Call Rule executed:** **Wake them for Sev 1**\n\nThe incident now matches it: its severity changed.\n\nAttached the following on-call policy to the incident:\n- Pol",
            ),
            (
                "OwnerRuleExecuted",
                "🛡️ **Incident Owner Rule executed:** **Ops takes Sev 1**\n\nThe incident now matches it: its severity changed.\n\nAssigned the following owner to the incident:\n- 👥 Ops",
            ),
        ])
    );
    // It has them now: the same change once more is no news.
    w.update("Incident", id, json!({ "incidentSeverityId": w.p.sev_low }))
        .await?;
    w.update("Incident", id, is_worse).await?;
    assert_eq!(w.news("Incident", id).await?, said(&[]));
    Ok(())
}

#[test]
fn a_rule_that_is_run_by_hand_says_what_it_did_pg() -> TestResult {
    on_a_deep_stack(a_rule_that_is_run_by_hand_says_what_it_did)
}

async fn a_rule_that_is_run_by_hand_says_what_it_did() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let record = json!({
        "projectId": w.p.project_id,
        "title": "Queue is long",
        "alertSeverityId": w.p.alert_sev_high,
    });
    let alert = w.create("Alert", record, json!({})).await?;
    assert_eq!(w.news("Alert", alert).await?, said(&[]));

    let labels = w.rule("Alert", LABEL, "Label alert", w.label, &[]).await?;
    let owners = w
        .rule("Alert", OWNER_TEAM, "Owner alert", w.ops, &[])
        .await?;
    let props =
        InteractionProps::for_user(w.p.user_a.to_string(), Some(w.p.project_id.to_string()));
    let [_, (.., of_an_alert), ..] = OF_EACH_KIND;
    let [label_entry, _, owner_entry] = of_an_alert else {
        return Err("an alert has three kinds of rule".into());
    };
    for expected in [said(&[*label_entry, *owner_entry]), said(&[])] {
        for (action, rule_id) in [
            (RuleAction::AddLabels, labels),
            (RuleAction::AddOwners, owners),
        ] {
            let pass = RuleRunPass {
                rule: (RuleRecordKind::Alert, action),
                rule_id,
                project_id: w.p.project_id,
                cursor: None,
                notify_owners: false,
                props: props.clone(),
            };
            assert_eq!(
                run_pass(&w.pool, &w.service, &pass)
                    .await?
                    .resources_matched,
                1
            );
        }
        assert_eq!(w.news("Alert", alert).await?, expected);
    }
    Ok(())
}
