//! A renamed custom field keeps its values: the records and templates that hold them, the saved
//! views that name the field and the fields that copy it all take its new name with it, or the
//! field keeps the old one (#18013).

use crate::support::{refusal, TestResult, World};
use ou_db_pg::DbError;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool, Postgres, Transaction};
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::time::Duration;
use uuid::Uuid;

/// Every kind of custom field, the tables that keep its values, and a list whose saved views name
/// its fields, where one does.
pub const KINDS: [(&str, &[&str], Option<&str>); 11] = [
    (
        "IncidentCustomField",
        &["Incident", "IncidentTemplate"],
        Some("all-incidents-table"),
    ),
    ("AlertCustomField", &["Alert"], Some("all-alerts-table")),
    (
        "ScheduledMaintenanceCustomField",
        &["ScheduledMaintenance", "ScheduledMaintenanceTemplate"],
        Some("all-scheduled-maintenance-events-table"),
    ),
    (
        "MonitorCustomField",
        &["Monitor", "MonitorTemplate"],
        Some("archived-monitors-table"),
    ),
    (
        "StatusPageCustomField",
        &["StatusPage"],
        Some("all-status-pages-table"),
    ),
    (
        "OnCallDutyPolicyCustomField",
        &["OnCallDutyPolicy"],
        Some("on-call-policies-table"),
    ),
    ("TeamCustomField", &["Team"], Some("settings-teams-table")),
    ("TeamMemberCustomField", &["ProjectUserProfile"], None),
    (
        "InventoryItemCustomField",
        &["InventoryItem"],
        Some("inventory-archived-table"),
    ),
    ("SecurityCaseCustomField", &["SecurityCase"], None),
    ("ServiceCustomField", &["Service"], Some("service-table")),
];

/// When every record was changed last, by anybody.
const CHANGED_AT: &str = "2026-01-02T03:04:05+00:00";

/// The states, severities and priorities that records are in.
const PLACES: [&str; 8] = [
    "IncidentState",
    "IncidentSeverity",
    "AlertState",
    "AlertSeverity",
    "ScheduledMaintenanceState",
    "MonitorStatus",
    "SecurityCaseStatus",
    "SecurityCasePriority",
];

/// A world whose records are quickly made.
pub struct Records {
    pub world: World,
    places: HashMap<&'static str, Uuid>,
    /// Another project.
    pub elsewhere: Uuid,
}

impl Records {
    pub async fn new() -> TestResult<Option<Self>> {
        let Some(world) = World::new().await? else {
            return Ok(None);
        };
        let mut places = HashMap::new();
        for table in PLACES {
            let mut place = json!({"name": "First", "color": "#ff0000"});
            if table != "AlertState" {
                place["slug"] = json!("first");
            }
            let order = if table == "MonitorStatus" {
                "priority"
            } else {
                "order"
            };
            place[order] = json!(1);
            places.insert(table, world.insert(table, place).await?);
        }
        let elsewhere = world.add_project("Elsewhere").await?;
        Ok(Some(Self {
            world,
            places,
            elsewhere,
        }))
    }

    /// A record of `table` with `custom_fields`, changed last at [`CHANGED_AT`] in its third
    /// version.
    pub async fn add(&self, table: &str, project: Uuid, custom_fields: &Value) -> TestResult<Uuid> {
        let slug = Uuid::new_v4().to_string();
        let mut row = match table {
            "Incident" => json!({
                "title": "Checkout is down", "slug": slug,
                "currentIncidentStateId": self.places["IncidentState"],
                "incidentSeverityId": self.places["IncidentSeverity"],
            }),
            "IncidentTemplate" => json!({
                "templateName": slug, "templateDescription": "For the shop",
                "title": "Checkout is down", "slug": slug,
            }),
            "Alert" => json!({
                "title": "The disk is full",
                "currentAlertStateId": self.places["AlertState"],
                "alertSeverityId": self.places["AlertSeverity"],
            }),
            "ScheduledMaintenance" => json!({
                "title": "Database upgrade", "slug": slug,
                "currentScheduledMaintenanceStateId": self.places["ScheduledMaintenanceState"],
                "startsAt": "2026-03-01T00:00:00.000Z", "endsAt": "2026-03-01T02:00:00.000Z",
            }),
            "ScheduledMaintenanceTemplate" => json!({
                "templateName": slug, "title": "Database upgrade", "slug": slug,
                "timezone": "UTC",
            }),
            "Monitor" => json!({
                "name": slug, "slug": slug, "monitorType": "Manual",
                "currentMonitorStatusId": self.places["MonitorStatus"],
            }),
            "MonitorTemplate" => json!({
                "templateName": slug, "slug": slug, "monitorType": "Manual",
            }),
            "ProjectUserProfile" => json!({"userId": self.world.add_user("bob").await?}),
            "InventoryItem" => json!({
                "entityKey": slug, "entityType": "Router", "source": "Manual",
            }),
            "SecurityCase" => json!({
                "title": "A strange sign-in",
                "securityCaseStatusId": self.places["SecurityCaseStatus"],
                "securityCasePriorityId": self.places["SecurityCasePriority"],
            }),
            _ => json!({"name": slug, "slug": slug}),
        };
        row["projectId"] = json!(project);
        let id = self.world.insert(table, row).await?;
        let holds = format!(r#"UPDATE "{table}" SET "customFields" = $2 WHERE "_id" = $1"#);
        sqlx::query(AssertSqlSafe(holds))
            .bind(id)
            .bind(Some(custom_fields).filter(|fields| !fields.is_null()))
            .execute(&self.world.pool)
            .await?;
        self.date(table, id).await?;
        Ok(id)
    }

    /// Dates the last change of a row to [`CHANGED_AT`], in its third version.
    pub async fn date(&self, table: &str, id: Uuid) -> TestResult {
        let date = format!(
            r#"UPDATE "{table}" SET "version" = 3, "updatedAt" = $2::text::timestamptz
               WHERE "_id" = $1"#
        );
        sqlx::query(AssertSqlSafe(date))
            .bind(id)
            .bind(CHANGED_AT)
            .execute(&self.world.pool)
            .await?;
        Ok(())
    }

    /// A saved view of `list` that keeps `view`.
    pub async fn save_view(&self, list: &str, project: Uuid, mut view: Value) -> TestResult<Uuid> {
        view["name"] = json!("By impact");
        view["tableId"] = json!(list);
        view["projectId"] = json!(project);
        view["itemsOnPage"] = json!(10);
        view["sort"] = json!({});
        let id = self.world.insert("TableView", view).await?;
        self.date("TableView", id).await?;
        Ok(id)
    }

    /// What `write` answers while `table` has no `column`.
    pub async fn without_column<T>(
        &self,
        table: &str,
        column: &str,
        write: impl Future<Output = T>,
    ) -> TestResult<T> {
        let call_it = |from: &str, to: &str| {
            sqlx::query(AssertSqlSafe(format!(
                r#"ALTER TABLE "{table}" RENAME COLUMN "{from}" TO "{to}""#
            )))
            .execute(&self.world.pool)
        };
        call_it(column, "hidden").await?;
        let answer = write.await;
        call_it("hidden", column).await?;
        Ok(answer)
    }

    /// The record, which nobody has changed since it was made.
    pub async fn untouched(&self, table: &str, id: Uuid) -> TestResult<Value> {
        let row = self.world.row(table, id).await?;
        assert_eq!(row["version"], json!(3), "{table}");
        assert_eq!(row["updatedAt"], json!(CHANGED_AT), "{table}");
        Ok(row)
    }

    async fn add_field(&self, fields: &str, name: &str) -> Result<Uuid, DbError> {
        let field =
            json!({"projectId": self.world.project, "name": name, "customFieldType": "Text"});
        let owner = self.world.as_owner();
        self.world.create(fields, field, &owner).await
    }

    async fn rename(&self, fields: &str, field: Uuid, name: &str) -> Result<u64, DbError> {
        let owner = self.world.as_owner();
        self.world
            .update(fields, &[field], json!({"name": name}), &owner)
            .await
    }
}

/// Commits `first` as soon as somebody waits for what it holds.
pub async fn commit_once_waited_for(pool: &PgPool, first: Transaction<'_, Postgres>) -> TestResult {
    for _ in 0..250 {
        let is_somebody_waiting: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                 WHERE "datname" = current_database() AND "wait_event_type" = 'Lock')"#,
        )
        .fetch_one(pool)
        .await?;
        if is_somebody_waiting {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    first.commit().await?;
    Ok(())
}

/// What a saved view keeps of a list that shows the field `name` and filters by it.
fn view_of(name: &str) -> Value {
    let (column, chip) = (
        format!("customFields.{name}"),
        format!("customField:{name}"),
    );
    json!({
        "columns": {"order": ["title", column], "hidden": [column]},
        "facets": {"facetSelections": {chip.as_str(): ["High"]}, "facetOperators": {chip: "is"}},
        "query": {"title": "outage"},
    })
}

#[tokio::test]
async fn a_renamed_field_of_any_kind_takes_its_values_along() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let project = records.world.project;
    for (fields, tables, list) in KINDS {
        let impact = records.add_field(fields, "Impact").await?;
        let region = records.add_field(fields, "Region").await?;
        // What a record holds before the rename, after it, and once the field is renamed back. A
        // field deleted since was called "Business Impact".
        let bags = [
            (
                json!({"Impact": "High", "Region": "East"}),
                json!({"Business Impact": "High", "Region": "East"}),
                json!({"Impact": "High", "Region": "East"}),
            ),
            (
                json!({"Impact": ["Low"], "Business Impact": "stale"}),
                json!({"Business Impact": ["Low"]}),
                json!({"Impact": ["Low"]}),
            ),
            (
                json!({"Business Impact": "stale", "Region": "North"}),
                json!({"Region": "North"}),
                json!({"Region": "North"}),
            ),
            (json!({}), json!({}), json!({})),
            (json!(["Impact"]), json!(["Impact"]), json!(["Impact"])),
            (Value::Null, Value::Null, Value::Null),
        ];
        let mut held = Vec::new();
        let mut theirs = Vec::new();
        for table in tables {
            for (before, after, back) in &bags {
                held.push((
                    *table,
                    records.add(table, project, before).await?,
                    after,
                    back,
                ));
            }
            let id = records.add(table, records.elsewhere, &bags[0].0).await?;
            theirs.push((*table, id));
        }
        let mut views = Vec::new();
        if let Some(list) = list {
            views.push(records.save_view(list, project, view_of("Impact")).await?);
        }
        let other_views = [
            records
                .save_view("workflows-table", project, view_of("Impact"))
                .await?,
            records
                .save_view(
                    list.unwrap_or("service-table"),
                    records.elsewhere,
                    view_of("Impact"),
                )
                .await?,
        ];

        // Onto a name that is taken, and together with another field: nothing moves.
        let onto_taken = records.rename(fields, impact, " region").await;
        assert!(
            matches!(onto_taken, Err(DbError::NameTaken { .. })),
            "{fields}: {onto_taken:?}"
        );
        let owner = records.world.as_owner();
        let both = json!({"name": "Business Impact"});
        let together = records
            .world
            .update(fields, &[impact, region], both, &owner)
            .await;
        assert!(refusal(together).contains("one at a time"), "{fields}");
        for (table, id, _, _) in &held {
            let bag = &records.untouched(table, *id).await?["customFields"];
            assert!(bag.get("Business Impact").is_none() || bag["Business Impact"] == "stale");
        }

        for (name, is_back) in [("Business Impact", false), ("Impact", true)] {
            let already = records.world.audit.updates().len();
            assert_eq!(records.rename(fields, impact, name).await?, 1, "{fields}");
            for (table, id, after, back) in &held {
                assert_eq!(
                    &records.untouched(table, *id).await?["customFields"],
                    if is_back { *back } else { *after },
                    "{table}: {name}"
                );
            }
            for (table, id) in &theirs {
                let theirs = records.untouched(table, *id).await?;
                assert_eq!(theirs["customFields"], bags[0].0, "{table}");
            }
            for view in &views {
                let view = records.untouched("TableView", *view).await?;
                for (part, expected) in view_of(name).as_object().into_iter().flatten() {
                    assert_eq!(&view[part.as_str()], expected, "{fields}: {name}");
                }
            }
            for view in other_views {
                let view = records.untouched("TableView", view).await?;
                assert_eq!(view["columns"], view_of("Impact")["columns"], "{fields}");
            }
            // The rename is in the audit log; no record it moved a value of is.
            let logged: BTreeSet<String> = records.world.audit.updates()[already..]
                .iter()
                .map(|update| update.event.table_name.clone())
                .collect();
            assert_eq!(logged, BTreeSet::from([fields.to_string()]));
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_field_whose_values_cannot_move_keeps_its_name() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let world = &records.world;
    let fields = "IncidentCustomField";
    let impact = records.add_field(fields, "Impact").await?;
    let bag = json!({"Impact": "High"});
    let incident = records.add("Incident", world.project, &bag).await?;
    let template = records.add("IncidentTemplate", world.project, &bag).await?;
    let view = records
        .save_view("all-incidents-table", world.project, view_of("Impact"))
        .await?;

    // The incidents move first; then their templates cannot, or the saved views.
    for (table, column) in [
        ("IncidentTemplate", "customFields"),
        ("TableView", "facets"),
    ] {
        let rename = records.rename(fields, impact, "Business Impact");
        let failed = records.without_column(table, column, rename).await?;
        assert_eq!(
            failed,
            Err(DbError::ServiceUnavailable(
                "The field still has its old name: the values your records have for it could not be moved to the new one. Nothing was changed. Please try again."
                    .to_string()
            ))
        );
        assert_eq!(world.row(fields, impact).await?["name"], "Impact");
        for (table, id) in [("Incident", incident), ("IncidentTemplate", template)] {
            assert_eq!(records.untouched(table, id).await?["customFields"], bag);
        }
        let view = records.untouched("TableView", view).await?;
        assert_eq!(view["columns"], view_of("Impact")["columns"]);
    }

    assert_eq!(records.rename(fields, impact, "Business Impact").await?, 1);
    let moved = world
        .stored("Incident", "customFields", &[incident])
        .await?;
    assert_eq!(moved, [json!({"Business Impact": "High"})]);
    Ok(())
}

/// Two people rename a field at the same moment. The second rename moves the values from where
/// the first one left them.
#[tokio::test]
async fn a_field_renamed_twice_at_once_keeps_its_values() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let world = &records.world;
    let fields = "ServiceCustomField";
    let tier = records.add_field(fields, "Tier").await?;
    let bag = json!({"Tier": "Gold"});
    let service = records.add("Service", world.project, &bag).await?;

    // The first rename has written all it writes, and is not through yet.
    let mut first = world.pool.begin().await?;
    for (write, id) in [
        (
            r#"UPDATE "ServiceCustomField" SET "name" = 'Level' WHERE "_id" = $1"#,
            tier,
        ),
        (
            r#"UPDATE "Service" SET "customFields" = '{"Level": "Gold"}' WHERE "_id" = $1"#,
            service,
        ),
    ] {
        sqlx::query(write).bind(id).execute(&mut *first).await?;
    }
    let (second, first) = tokio::join!(
        records.rename(fields, tier, "Service level"),
        commit_once_waited_for(&world.pool, first)
    );
    first?;
    assert_eq!(second?, 1);

    assert_eq!(world.row(fields, tier).await?["name"], "Service level");
    let kept = world.stored("Service", "customFields", &[service]).await?;
    assert_eq!(kept, [json!({"Service level": "Gold"})]);
    Ok(())
}

#[tokio::test]
async fn a_renamed_monitor_field_is_still_copied_by_the_fields_that_copy_it() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let world = &records.world;
    let owner = world.as_owner();
    let tier = records.add_field("MonitorCustomField", "Tier").await?;
    records.add_field("MonitorCustomField", "Site").await?;
    let copying = |name: &str, copied: &str| {
        json!({
            "projectId": world.project, "name": name, "customFieldType": "Text",
            "mapFromResourceType": "Monitor", "mapFromCustomFieldName": copied,
        })
    };
    let mut copies = Vec::new();
    for fields in [
        "IncidentCustomField",
        "AlertCustomField",
        "ScheduledMaintenanceCustomField",
    ] {
        let of_tier = world
            .create(fields, copying("Monitor tier", "Tier"), &owner)
            .await?;
        let of_site = world
            .create(fields, copying("Monitor site", "Site"), &owner)
            .await?;
        let mut theirs = copying("Monitor tier", "Tier");
        theirs["projectId"] = json!(records.elsewhere);
        let theirs = world.insert(fields, theirs).await?;
        copies.push((fields, [of_tier, of_site, theirs]));
    }
    let monitor = records
        .add("Monitor", world.project, &json!({"Tier": "Gold"}))
        .await?;
    let alert = records.add("Alert", world.project, &json!({})).await?;
    sqlx::query(r#"UPDATE "Alert" SET "monitorId" = $2 WHERE "_id" = $1"#)
        .bind(alert)
        .bind(monitor)
        .execute(&world.pool)
        .await?;

    assert_eq!(
        records
            .rename("MonitorCustomField", tier, "Service tier")
            .await?,
        1
    );
    for (fields, ids) in copies {
        assert_eq!(
            world.stored(fields, "mapFromCustomFieldName", &ids).await?,
            [json!("Service tier"), json!("Site"), json!("Tier")],
            "{fields}"
        );
    }

    // A new value of the monitor reaches its alert under the alert field's own name.
    let changed = json!({"customFields": {"Service tier": "Silver"}});
    world.update("Monitor", &[monitor], changed, &owner).await?;
    let copied = world.stored("Alert", "customFields", &[alert]).await?;
    assert_eq!(copied, [json!({"Monitor tier": "Silver"})]);
    Ok(())
}

/// A template places an incident's field by its key (#18683).
#[tokio::test]
async fn a_new_fields_key_spells_out_its_name_and_is_no_other_fields() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let world = &records.world;
    let fields = "IncidentCustomField";
    for (name, key) in [
        ("Größe", "grosse"),
        ("Numéro client", "numero_client"),
        ("Ｆｕｌｌ Ｗｉｄｔｈ", "full_width"),
        ("影响", "field"),
        ("Влияние", "field_2"),
    ] {
        let field = records.add_field(fields, name).await?;
        assert_eq!(
            world.row(fields, field).await?["variableKey"],
            key,
            "{name}"
        );
        // It is the field's for good.
        records.rename(fields, field, &format!("{name} 2")).await?;
        assert_eq!(
            world.row(fields, field).await?["variableKey"],
            key,
            "{name}"
        );
    }

    // One saved with a gap for its accent keeps its key, and answers to `priorite` as well.
    let gapped = json!({"name": "Priorité", "customFieldType": "Text", "variableKey": "priorit"});
    let gapped = world.insert(fields, gapped).await?;
    let new = records.add_field(fields, "Priorite").await?;
    let keys = world.stored(fields, "variableKey", &[gapped, new]).await?;
    assert_eq!(keys, [json!("priorit"), json!("priorite_2")]);
    Ok(())
}
