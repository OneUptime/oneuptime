//! The monitor made for a data check, a reconciliation, a data product or a BI tool, and what
//! saving the record again changes in it.
//!
//! Once made, it is a monitor like any other: people pick its on-call policies and severities,
//! turn its incident off, write its texts, add criteria of their own. A save changes in it only
//! what the record says: the monitor's name, how far back its query reads, the condition with
//! its threshold, and the texts nobody has changed.
//!
//! It is made, changed and deleted as whoever saves the record, with their permissions.

use crate::data_observability::check_condition::{describes_a_condition, Comparison};
use crate::data_observability::event_monitor::{created_id, numbers_taken_name};
use crate::data_observability::read_scope::{db, table};
use ou_db_pg::{CreateBy, DbError, DeleteBy, InteractionProps, PgService, UpdateBy};
use ou_model_hooks::monitor_steps_identity::{criteria_of_step_mut, steps_in_mut};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// What a monitor says of the record it was made for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorTexts {
    /// The query's title and description, and the chart's legend: the record's name.
    pub query_title: String,
    pub query_description: String,
    pub legend: String,
    /// What the incident and the alert say.
    pub incident_title: String,
    pub incident_description: String,
    /// The unhealthy criteria's name and description.
    pub criteria_name: String,
    pub criteria_description: String,
}

/// Stands in a text for the words of a check's condition, whichever it was.
pub(super) const ANY_CONDITION: &str = "\u{0}";

/// What a record says now of its monitor.
pub(super) struct RecordSays<'a> {
    /// The metric that its query reads, and the attribute with the record's id, which the query
    /// is filtered on.
    pub(super) metric_name: &'a str,
    pub(super) attribute: (&'a str, &'a str),
    /// How far back the query reads, where the record decides that.
    pub(super) rolling_time: Option<&'a str>,
    /// When the monitor alerts, where the record decides that.
    pub(super) condition: Option<Comparison>,
    pub(super) texts: MonitorTexts,
    /// The texts of a monitor made when the record had this name, with [`ANY_CONDITION`] in them.
    pub(super) texts_for: Box<dyn Fn(&str) -> MonitorTexts + Send + Sync + 'a>,
}

/// Whether a text is as it was `written`.
fn is_as_written(text: &str, written: &str) -> bool {
    match written.split_once(ANY_CONDITION) {
        None => text == written,
        Some((before, after)) => text
            .strip_prefix(before)
            .and_then(|rest| rest.strip_suffix(after))
            .is_some_and(describes_a_condition),
    }
}

/// The texts of the criteria made with a monitor: those it may have been given, and those it
/// gets now.
struct Texts<'a> {
    given: [MonitorTexts; 2],
    now: &'a MonitorTexts,
}

impl Texts<'_> {
    /// Whether nobody has changed the text at `key`.
    fn is_as_given(
        &self,
        object: &Map<String, Value>,
        key: &str,
        which: fn(&MonitorTexts) -> &String,
    ) -> bool {
        let text = object.get(key).and_then(Value::as_str);
        text.is_some_and(|text| {
            let mut given = self.given.iter();
            given.any(|given| is_as_written(text, which(given)))
        })
    }

    /// Brings the text at `key` up to date, unless somebody has changed it.
    fn renew(
        &self,
        object: &mut Map<String, Value>,
        key: &str,
        which: fn(&MonitorTexts) -> &String,
    ) {
        if self.is_as_given(object, key, which) {
            object.insert(key.to_string(), json!(which(self.now)));
        }
    }

    fn renew_criteria(&self, criteria: &mut Map<String, Value>) {
        self.renew(criteria, "name", |texts| &texts.criteria_name);
        self.renew(criteria, "description", |texts| &texts.criteria_description);
        for key in ["incidents", "alerts"] {
            let records = criteria.get_mut(key).and_then(Value::as_array_mut);
            let records = records.into_iter().flatten();
            for record in records.filter_map(Value::as_object_mut) {
                self.renew(record, "title", |texts| &texts.incident_title);
                self.renew(record, "description", |texts| &texts.incident_description);
            }
        }
    }
}

/// Whether a filter compares the value of the query `alias` names, or names no query.
fn compares_value_of(filter: &Map<String, Value>, alias: &str) -> bool {
    let options = filter.get("metricMonitorOptions");
    let named = options.and_then(|options| options.get("metricAlias")?.as_str());
    filter.get("checkOn").and_then(Value::as_str) == Some("Metric Value")
        && named.is_none_or(|named| named.is_empty() || named == alias)
}

/// What a criteria compares the value of the query `alias` names with, first.
fn comparison_in(criteria: &Map<String, Value>, alias: &str) -> Option<Comparison> {
    let filters = criteria.get("filters")?.as_array()?;
    let mut filters = filters.iter().filter_map(Value::as_object);
    Comparison::in_filter(filters.find(|filter| compares_value_of(filter, alias))?)
}

/// The filters of a criteria that compare the value of the query `alias` names.
fn filters_on<'a>(
    criteria: &'a mut Map<String, Value>,
    alias: &'a str,
) -> impl Iterator<Item = &'a mut Map<String, Value>> {
    let filters = criteria.get_mut("filters").and_then(Value::as_array_mut);
    let filters = filters.into_iter().flatten();
    let filters = filters.filter_map(Value::as_object_mut);
    filters.filter(move |filter| compares_value_of(filter, alias))
}

impl RecordSays<'_> {
    /// The place, among the queries of a step, of the one that reads the record's metric.
    fn place_of_query(&self, step: &Map<String, Value>) -> Option<usize> {
        let (attribute, id) = self.attribute;
        let queries = step.get("metricMonitor")?;
        let queries = queries.pointer("/metricViewConfig/queryConfigs")?;
        queries.as_array()?.iter().position(|query| {
            let Some(filter) = query.pointer("/metricQueryData/filterData") else {
                return false;
            };
            let attributes = filter.get("attributes");
            let filtered_on = attributes.and_then(|all| all.get(attribute)?.as_str());
            let metric = filter.get("metricName").and_then(Value::as_str);
            metric == Some(self.metric_name) && filtered_on == Some(id)
        })
    }

    /// The place of the criteria that was made with the monitor: the one with the name and the
    /// description it was given, else with one of them, else the one that compares the value as
    /// a check's condition does. Where several are alike, it is the one that says already what
    /// the record says.
    fn place_of_criteria(
        &self,
        criteria: &[&mut Map<String, Value>],
        alias: &str,
        texts: &Texts<'_>,
    ) -> Option<usize> {
        let has_name = |criteria: &Map<String, Value>| {
            texts.is_as_given(criteria, "name", |texts| &texts.criteria_name)
        };
        let has_description = |criteria: &Map<String, Value>| {
            texts.is_as_given(criteria, "description", |texts| &texts.criteria_description)
        };
        let places = |is_it: &dyn Fn(&Map<String, Value>) -> bool| -> Vec<usize> {
            let criteria = criteria.iter().enumerate();
            let found = criteria.filter(|(_, criteria)| is_it(criteria));
            found.map(|(place, _)| place).collect()
        };
        let mut found = places(&|criteria| has_name(criteria) && has_description(criteria));
        if found.is_empty() {
            found = places(&|criteria| has_name(criteria) || has_description(criteria));
        }
        if found.is_empty() {
            found = places(&|criteria| {
                comparison_in(criteria, alias).is_some_and(Comparison::is_condition)
            });
        }
        if found.len() > 1 {
            found.retain(|place| {
                let compared = comparison_in(criteria[*place], alias);
                compared.is_some() && compared == self.condition
            });
        }
        match found.as_slice() {
            [place] => Some(*place),
            _ => None,
        }
    }

    /// The saved steps with what the record says now, and all else as it is. `None` where its
    /// query, or the condition it says, is not found in them any more.
    pub(super) fn in_steps(&self, saved: &Value) -> Option<Value> {
        let mut steps = saved.clone();
        let step = steps_in_mut(&mut steps).find(|step| self.place_of_query(step).is_some())?;
        let place = self.place_of_query(step)?;
        let reads = step.get_mut("metricMonitor")?.as_object_mut()?;
        if let Some(rolling_time) = self.rolling_time {
            reads.insert("rollingTime".to_string(), json!(rolling_time));
        }
        let queries = reads.get_mut("metricViewConfig")?.get_mut("queryConfigs")?;
        let about = queries.get_mut(place)?.get_mut("metricAliasData")?;
        let about = about.as_object_mut()?;
        let text = |key: &str| about.get(key).and_then(Value::as_str).unwrap_or_default();
        let alias = text("metricVariable").to_string();
        // The chart's legend is the name the record had, unless somebody has changed it.
        let had = (self.texts_for)(text("legend"));
        if text("title") == had.query_title && text("description") == had.query_description {
            for (key, now) in [
                ("title", &self.texts.query_title),
                ("description", &self.texts.query_description),
                ("legend", &self.texts.legend),
            ] {
                about.insert(key.to_string(), json!(now));
            }
        }
        let texts = Texts {
            given: [had, (self.texts_for)(&self.texts.legend)],
            now: &self.texts,
        };

        let mut criteria: Vec<&mut Map<String, Value>> = criteria_of_step_mut(step).collect();
        let place = self.place_of_criteria(&criteria, &alias, &texts);
        if let Some(condition) = self.condition {
            let filter = filters_on(criteria.get_mut(place?)?, &alias).next()?;
            let before = Comparison::in_filter(filter);
            condition.put_in(filter);
            // The healthy criteria follows, unless somebody has made it another one.
            let before = before.filter(|before| before.is_condition());
            if let Some(recovery) = before.map(Comparison::recovery) {
                for criteria in &mut criteria {
                    for filter in filters_on(criteria, &alias) {
                        if Comparison::in_filter(filter) == Some(recovery) {
                            condition.recovery().put_in(filter);
                        }
                    }
                }
            }
        }
        if let Some(criteria) = place.and_then(|place| criteria.get_mut(place)) {
            texts.renew_criteria(criteria);
        }
        Some(steps)
    }
}

/// The monitor to make for a record.
pub(super) struct NewMonitor {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) steps: Value,
}

/// Makes the monitor of a record, as `props`.
pub(super) async fn make_monitor(
    service: &PgService,
    project_id: Uuid,
    monitor: NewMonitor,
    props: &InteractionProps,
) -> Result<Uuid, DbError> {
    let data = Map::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        ("name".to_string(), json!(monitor.name)),
        ("description".to_string(), json!(monitor.description)),
        ("monitorType".to_string(), json!("Metrics")),
        ("monitorSteps".to_string(), monitor.steps),
    ]);
    let mut create_by = CreateBy::new(data, props.clone());
    // A name OneUptime picked: numbered, not refused, if it is taken.
    create_by.misc_data_props = numbers_taken_name();
    let created = service.create_with(table("Monitor")?, create_by).await?;
    created_id(&created.record, "monitor")
}

/// The monitor that was made for a record, as it is now.
pub(super) struct LiveMonitor {
    pub(super) id: Uuid,
    name: Option<String>,
    steps: Option<Value>,
}

impl LiveMonitor {
    /// The monitor `id` of the project, unless someone deleted it on the Monitors page.
    pub(super) async fn read(
        pool: &PgPool,
        project_id: Uuid,
        id: Option<Uuid>,
    ) -> Result<Option<Self>, DbError> {
        let Some(id) = id else {
            return Ok(None);
        };
        let found: Option<(Option<String>, Option<Value>)> = sqlx::query_as(
            r#"SELECT "name", "monitorSteps" FROM "Monitor"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(db)?;
        Ok(found.map(|(name, steps)| Self { id, name, steps }))
    }

    /// Changes in the monitor what its record says now, as `props`, who are told when they may not
    /// change it. `false` where what the record says is not found in it any more: the monitor is
    /// then left as it is.
    pub(super) async fn follow(
        &self,
        service: &PgService,
        name: &str,
        says: &RecordSays<'_>,
        props: &InteractionProps,
    ) -> Result<bool, DbError> {
        let Some(steps) = self.steps.as_ref().and_then(|saved| says.in_steps(saved)) else {
            return Ok(false);
        };
        let mut data = Map::new();
        if self.name.as_deref() != Some(name) {
            data.insert("name".to_string(), json!(name));
        }
        if self.steps.as_ref() != Some(&steps) {
            data.insert("monitorSteps".to_string(), steps);
        }
        if !data.is_empty() {
            let mut update_by = UpdateBy::by_id(self.id, data, props.clone());
            // A name OneUptime picked: numbered, not refused, if it is taken.
            update_by.misc_data_props = numbers_taken_name();
            if service.update_by(table("Monitor")?, update_by).await? == 0 {
                return Err(out_of_reach("change"));
            }
        }
        Ok(true)
    }

    /// Deletes the monitor of a record that wants none any more, as `props`, who are told when
    /// they may not delete it.
    pub(super) async fn remove(
        &self,
        service: &PgService,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let delete_by = DeleteBy::by_id(self.id, props.clone());
        if service.delete_by(table("Monitor")?, delete_by).await? == 0 {
            return Err(out_of_reach("delete"));
        }
        Ok(())
    }
}

/// Why a monitor is as it was after a write that did not reach it: a permission for the monitors
/// with some labels finds no other.
fn out_of_reach(to_do: &str) -> DbError {
    DbError::NotAuthorized(format!(
        "You do not have permission to {to_do} its monitor. The monitor was left as it is."
    ))
}

/// Why a save left the monitor of a record as it is.
pub(super) fn left_as_it_is(record: &str) -> DbError {
    DbError::BadData(format!(
        "Somebody changed its monitor, and what this {record} says is not found there any more. The monitor was left as it is. Change it on its own page, or delete it and save the {record} again to get a new one."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::bi::refresh_alert::{
        self, bi_refresh_says, build_bi_refresh_monitor_steps,
    };
    use crate::data_observability::check_alerts::{
        self, build_data_check_monitor_steps, check_says, DataCheckMonitorStepArgs, ProjectSeed,
    };
    use crate::data_observability::product_sync::{
        self, build_data_product_monitor_steps, product_says, ProductSeed,
    };
    use crate::data_observability::reconciliation_sync::{
        self, build_data_reconciliation_monitor_steps, reconciliation_says,
    };

    /// The ids of steps made in a test: the same ones each time.
    fn ids() -> impl FnMut() -> String {
        let mut next = 0;
        move || {
            next += 1;
            format!("id-{next}")
        }
    }

    fn seed() -> ProjectSeed {
        ProjectSeed {
            online_monitor_status_id: "on".to_string(),
            offline_monitor_status_id: "off".to_string(),
            incident_severity_id: "sev".to_string(),
            alert_severity_id: "asev".to_string(),
        }
    }

    fn check<'a>(
        check_name: &'a str,
        condition: &'a str,
        threshold: Option<f64>,
        interval_in_minutes: i64,
    ) -> DataCheckMonitorStepArgs<'a> {
        DataCheckMonitorStepArgs {
            check_id: "c1",
            check_name,
            table_key: "public.orders",
            condition,
            threshold,
            interval_in_minutes,
        }
    }

    fn check_steps(args: &DataCheckMonitorStepArgs<'_>) -> Value {
        build_data_check_monitor_steps(args, &seed(), ids())
    }

    fn product_steps(name: &str) -> Value {
        let seed = ProductSeed {
            online_monitor_status_id: "on".to_string(),
            degraded_monitor_status_id: "degraded".to_string(),
            incident_severity_id: "sev".to_string(),
            alert_severity_id: "asev".to_string(),
        };
        build_data_product_monitor_steps("p1", name, &seed, ids())
    }

    fn reconciliation_steps(name: &str, minutes: i64) -> Value {
        build_data_reconciliation_monitor_steps("r1", name, minutes, &seed(), ids())
    }

    fn bi_tool_steps(name: &str) -> Value {
        build_bi_refresh_monitor_steps("b1", name, &seed(), ids())
    }

    fn step(steps: &mut Value) -> &mut Value {
        &mut steps["value"]["monitorStepsInstanceArray"][0]["value"]
    }

    fn query(steps: &mut Value) -> &mut Value {
        &mut step(steps)["metricMonitor"]["metricViewConfig"]["queryConfigs"][0]
    }

    /// The criteria at `place`: of new steps, the first is the unhealthy one.
    fn criteria(steps: &mut Value, place: usize) -> &mut Value {
        &mut step(steps)["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][place]["value"]
    }

    /// Steps after somebody has edited the monitor on its own page: who is paged and how severe
    /// it is, a title and a note, no incident, and a criteria of their own before the others.
    fn as_chosen(mut steps: Value) -> Value {
        let made = criteria(&mut steps, 0);
        made["createIncidents"] = json!(false);
        made["incidents"][0]["onCallPolicyIds"] = json!(["policy-1"]);
        made["incidents"][0]["incidentSeverityId"] =
            json!({ "_type": "ObjectID", "value": "worst" });
        made["incidents"][0]["title"] = json!("Call finance first");
        made["incidents"][0]["remediationNotes"] = json!("Ask the warehouse team.");
        made["alerts"][0]["onCallPolicyIds"] = json!(["policy-2"]);
        made["alerts"][0]["alertSeverityId"] = json!({ "_type": "ObjectID", "value": "high" });
        let alias = &query(&mut steps)["metricAliasData"]["metricVariable"];
        let own = json!({
            "_type": "MonitorCriteriaInstance",
            "value": {
                "id": "own",
                "name": "Far too many",
                "monitorStatusId": "off",
                "filterCondition": "All",
                "filters": [{
                    "checkOn": "Metric Value",
                    "filterType": "Greater Than",
                    "value": 1000,
                    "metricMonitorOptions": { "metricAggregationType": "Any Value", "metricAlias": alias },
                }],
                "createAlerts": true,
                "alerts": [{ "id": "own-alert", "title": "Far too many", "onCallPolicyIds": ["policy-3"] }],
            },
        });
        let all = &mut step(&mut steps)["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"];
        if let Some(all) = all.as_array_mut() {
            all.insert(0, own);
        }
        steps
    }

    #[test]
    fn a_save_changes_what_the_record_says_and_keeps_what_people_chose() {
        let made = check_steps(&check("Orders have a total", "Above", Some(5.0), 60));
        let cases = [
            ("Orders have a total", "Above", Some(7.5), 60),
            ("Orders have a total", "Below", Some(5.0), 60),
            ("Orders have a total", "Unusually Low", None, 60),
            ("Orders have a total", "Above", Some(5.0), 1440),
            ("Orders have totals", "Above", Some(5.0), 60),
            ("Orders have totals", "Unusually High", None, 15),
        ]
        .map(|(name, condition, threshold, minutes)| {
            let args = check(name, condition, threshold, minutes);
            (made.clone(), check_says(&args), check_steps(&args))
        });
        let others = [
            (
                product_steps("Revenue"),
                product_says("p1", "Revenue v2"),
                product_steps("Revenue v2"),
            ),
            (
                reconciliation_steps("Orders match", 15),
                reconciliation_says("r1", "Orders agree", 1440),
                reconciliation_steps("Orders agree", 1440),
            ),
            (
                bi_tool_steps("Finance"),
                bi_refresh_says("b1", "Sales"),
                bi_tool_steps("Sales"),
            ),
        ];
        for (saved, says, after) in cases.into_iter().chain(others) {
            assert_eq!(says.in_steps(&saved), Some(after.clone()));
            assert_eq!(says.in_steps(&as_chosen(saved)), Some(as_chosen(after)));
        }
    }

    #[test]
    fn a_save_that_says_nothing_new_changes_nothing() {
        let args = check("Orders have a total", "Unusually High", None, 60);
        for (saved, says) in [
            (check_steps(&args), check_says(&args)),
            (product_steps("Revenue"), product_says("p1", "Revenue")),
            (
                reconciliation_steps("Orders match", 60),
                reconciliation_says("r1", "Orders match", 60),
            ),
            (bi_tool_steps("Finance"), bi_refresh_says("b1", "Finance")),
        ] {
            let saved = as_chosen(saved);
            assert_eq!(says.in_steps(&saved), Some(saved));
        }
    }

    #[test]
    fn a_threshold_set_in_the_monitor_gives_way_to_the_checks() {
        let says = check_says(&check("Orders have a total", "Above", Some(7.5), 60));
        let mut saved = check_steps(&check("Orders have a total", "Above", Some(5.0), 60));
        // As a form saves a number somebody typed. The alert is over at a value of their own.
        criteria(&mut saved, 0)["filters"][0]["value"] = json!("10");
        criteria(&mut saved, 1)["filters"][0]["value"] = json!(3);
        let mut after = check_steps(&check("Orders have a total", "Above", Some(7.5), 60));
        criteria(&mut after, 1)["filters"][0]["value"] = json!(3);
        assert_eq!(says.in_steps(&saved), Some(after));
    }

    #[test]
    fn how_sensitive_a_learned_condition_is_and_how_a_product_is_read_stay() {
        let sensitivity = |steps: &mut Value| {
            criteria(steps, 0)["filters"][0]["metricMonitorOptions"]["anomalyDetection"] =
                json!({ "sensitivity": "High" });
        };
        let mut saved = check_steps(&check("Orders", "Unusually High", None, 60));
        let mut after = check_steps(&check("All orders", "Unusually Low", None, 60));
        sensitivity(&mut saved);
        sensitivity(&mut after);
        let says = check_says(&check("All orders", "Unusually Low", None, 60));
        assert_eq!(says.in_steps(&saved), Some(after));

        let two_late_tables_in_an_hour = |steps: &mut Value| {
            step(steps)["metricMonitor"]["rollingTime"] = json!("Past 1 Hour");
            criteria(steps, 0)["filters"][0]["value"] = json!(1);
        };
        let (mut saved, mut after) = (product_steps("Revenue"), product_steps("Sales"));
        two_late_tables_in_an_hour(&mut saved);
        two_late_tables_in_an_hour(&mut after);
        assert_eq!(product_says("p1", "Sales").in_steps(&saved), Some(after));
    }

    #[test]
    fn a_charts_labels_somebody_wrote_stay() {
        let labels = |steps: &mut Value| {
            for key in ["title", "legend"] {
                query(steps)["metricAliasData"][key] = json!("Missing totals");
            }
        };
        let mut saved = check_steps(&check("Orders", "Above", Some(5.0), 60));
        let mut after = check_steps(&check("Orders", "Above", Some(6.0), 60));
        labels(&mut saved);
        labels(&mut after);
        let says = check_says(&check("Orders", "Above", Some(6.0), 60));
        assert_eq!(says.in_steps(&saved), Some(after));
    }

    #[test]
    fn a_criteria_under_another_name_is_found_by_what_it_compares() {
        let renamed = |mut steps: Value, place: usize| {
            for key in ["name", "description"] {
                criteria(&mut steps, place)[key] = json!("Totals missing");
            }
            steps
        };
        let made = check_steps(&check("Orders", "Above", Some(5.0), 60));
        let above_six = check("Orders", "Above", Some(6.0), 60);
        let after = check_steps(&above_six);
        assert_eq!(
            check_says(&above_six).in_steps(&renamed(made.clone(), 0)),
            Some(renamed(after, 0))
        );
        // Next to another that compares alike, it is the one that says what the check says.
        let two = renamed(as_chosen(made), 1);
        assert_eq!(check_says(&above_six).in_steps(&two), None);
        let daily = check("Orders", "Above", Some(5.0), 1440);
        assert_eq!(
            check_says(&daily).in_steps(&two),
            Some(renamed(as_chosen(check_steps(&daily)), 1))
        );
    }

    #[test]
    fn a_monitor_that_reads_or_compares_something_else_is_left_as_it_is() {
        let args = check("Orders", "Above", Some(5.0), 60);
        let says = check_says(&args);
        let mut other_metric = check_steps(&args);
        query(&mut other_metric)["metricQueryData"]["filterData"]["metricName"] = json!("orders");
        let mut other_check = check_steps(&args);
        query(&mut other_check)["metricQueryData"]["filterData"]["attributes"] =
            json!({ "oneuptime.data.check.id": "c2" });
        let mut no_condition = check_steps(&args);
        criteria(&mut no_condition, 0)["filters"] = json!([]);
        let mut other_query = check_steps(&args);
        criteria(&mut other_query, 0)["filters"][0]["metricMonitorOptions"]["metricAlias"] =
            json!("b");
        for left in [
            other_metric,
            other_check,
            no_condition,
            other_query,
            json!({}),
        ] {
            assert_eq!(says.in_steps(&left), None, "{left}");
        }
        assert_eq!(
            product_says("p2", "Revenue").in_steps(&product_steps("Revenue")),
            None
        );
    }

    #[test]
    fn steps_written_without_their_types_are_read_too() {
        let bare = |steps: Value| {
            let mut value = steps["value"].clone();
            let mut step = value["monitorStepsInstanceArray"][0]["value"].clone();
            let criteria = &step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"];
            let criteria = [&criteria[0]["value"], &criteria[1]["value"]];
            step["monitorCriteria"] = json!({ "monitorCriteriaInstanceArray": criteria });
            value["monitorStepsInstanceArray"] = json!([step]);
            value
        };
        let made = check_steps(&check("Orders", "Above", Some(5.0), 60));
        let below = check("Orders", "Below", Some(1.0), 15);
        assert_eq!(
            check_says(&below).in_steps(&bare(made)),
            Some(bare(check_steps(&below)))
        );
    }

    /// The Dashboard says why a monitor was not made or changed in its reader's language, by the
    /// English words.
    #[test]
    fn why_a_monitor_is_not_in_step_is_said_in_the_dashboards_words() {
        let dashboards = include_str!(
            "../../../../../packages/Common/Types/DataObservability/DataCheckRefusals.ts"
        );
        let records = ["check", "reconciliation", "data product", "BI tool"];
        let left = records.map(|record| left_as_it_is(record).to_string());
        let unreached = ["change", "delete"].map(|to_do| out_of_reach(to_do).to_string());
        let not_made = [
            check_alerts::CHECK_NOT_FOUND_MESSAGE,
            check_alerts::MISSING_SEED_MESSAGE,
            reconciliation_sync::RECONCILIATION_NOT_FOUND,
            reconciliation_sync::SOURCE_NEEDS_TABLE,
            reconciliation_sync::TARGET_NEEDS_TABLE,
            reconciliation_sync::MISSING_STATUSES,
            product_sync::PRODUCT_NOT_FOUND,
            product_sync::MISSING_SEED_MESSAGE,
            refresh_alert::BI_TOOL_NOT_FOUND,
            refresh_alert::MISSING_SEED_MESSAGE,
        ]
        .map(str::to_string);
        for says in left.iter().chain(&unreached).chain(&not_made) {
            assert!(dashboards.contains(&format!("\"{says}\"")), "{says}");
        }
    }
}
