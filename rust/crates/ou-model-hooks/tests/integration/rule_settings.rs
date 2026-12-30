//! What a rule applies to, written as conditions by the Dashboard and as settings through the API,
//! Terraform and workflows: what was written last counts, for every kind of rule there is.

use super::support::{refusal, TestResult, World};
use ou_db_pg::rule_emptied_limits::lists_of;
use ou_db_pg::testing::{any_record, store_record};
use ou_db_pg::{find_table, DbError, InteractionProps, ListChange, ListChanges, UpdateBy};
use ou_schema_ir::{pg_tables, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

type Rule = &'static PgTableDescriptor;

/// The settings of each kind of rule: what it can match a record by.
const SETTINGS: &str = include_str!("../../src/rule_criteria_fields_by_model.json");

const EMPTY_SETTINGS: &str =
    include_str!("../../../ou-db-pg/migrations/1809358640000-EmptySettingsBesideConditions.sql");

/// The settings that a kind of rule was given after [`EMPTY_SETTINGS`], with the migration that adds
/// them. No rule had one when it ran, and what is written to a rule since empties them.
const SETTINGS_SINCE: [(&str, &str, &str); 6] = [
    ("AlertLabelRule", "monitorType", LABEL_BY_MONITOR_TYPE),
    ("IncidentLabelRule", "monitorType", LABEL_BY_MONITOR_TYPE),
    ("AlertOwnerRule", "monitorType", OWNERS_BY_MONITOR_TYPE),
    ("IncidentOwnerRule", "monitorType", OWNERS_BY_MONITOR_TYPE),
    ("AlertPrivacyRule", "monitorType", OWNERS_BY_MONITOR_TYPE),
    ("IncidentPrivacyRule", "monitorType", OWNERS_BY_MONITOR_TYPE),
];
const LABEL_BY_MONITOR_TYPE: &str =
    include_str!("../../../ou-db-pg/migrations/1809359051000-LabelByMonitorType.sql");
const OWNERS_BY_MONITOR_TYPE: &str =
    include_str!("../../../ou-db-pg/migrations/1809359190000-OwnersAndPrivacyByMonitorType.sql");

/// What an older Dashboard, and a trigger, wrote into a rule's first pattern beside its conditions.
const NEVER_MATCHES: &str = "(?!)";

/// Every kind of rule there is: it has conditions, and a note on the limits that deletes emptied.
fn every_rule() -> impl Iterator<Item = Rule> {
    let has = |table: Rule, column: &str| table.find_column(column).is_some();
    pg_tables()
        .iter()
        .filter(move |table| has(table, "criteria") && has(table, "emptiedLimits"))
}

/// A setting of a kind of rule, as these tests write it.
struct Setting {
    field: &'static str,
    /// The comparison of a condition that says the same.
    compared: &'static str,
    /// One that says something else than the setting can.
    turned_round: &'static str,
    /// Two things it can say, each as a condition and as the setting.
    says: [(Value, Value); 2],
    /// The setting when it says nothing.
    empty: Value,
    /// What an AI rule or a runbook rule is about when it can match by it.
    signal: &'static str,
}

impl Setting {
    fn condition(&self, compared: &str, which: usize) -> Value {
        condition(self.field, compared, self.says[which].0.clone())
    }

    fn says(&self, which: usize) -> &Value {
        &self.says[which].1
    }
}

fn condition(field: &str, compared: &str, value: Value) -> Value {
    json!({ "field": field, "operator": compared, "value": value })
}

fn criteria(filters: &[Value]) -> Value {
    json!({ "schemaVersion": 1, "filterCondition": "All", "filters": filters })
}

/// The conditions of a rule of the kind `rule`: those of a reminder rule say that it is on.
fn criteria_of(rule: Rule, filters: &[Value]) -> Value {
    let mut criteria = criteria(filters);
    if rule.table_name.ends_with("ReminderRule") {
        criteria["isEnabled"] = json!(true);
    }
    criteria
}

/// The records of `ids`, as a list names them.
fn records(ids: &[Uuid]) -> Value {
    ids.iter().map(|id| json!({ "_id": id })).collect()
}

/// The project's rules, and two records of every kind that a rule can name.
struct Rules {
    world: World,
    settings: BTreeMap<String, Vec<String>>,
    named: BTreeMap<&'static str, [Uuid; 2]>,
}

impl Rules {
    async fn new() -> TestResult<Option<Self>> {
        let Some(world) = World::new().await? else {
            return Ok(None);
        };
        let mut named = BTreeMap::new();
        for list in every_rule().flat_map(|rule| lists_of(rule.table_name)) {
            named
                .entry(list.record_table)
                .or_insert_with(|| [Uuid::new_v4(), Uuid::new_v4()]);
        }
        for (name, ids) in &named {
            let table = find_table(name).ok_or(*name)?;
            for id in ids {
                let mut record = any_record(table, *id, world.project, |column| !column.nullable);
                // A record that is archived cannot be picked.
                if let Some(archived) = record.get_mut("isArchived") {
                    *archived = json!(false);
                }
                store_record(&world.pool, name, &record).await?;
            }
        }
        let settings = serde_json::from_str(SETTINGS)?;
        Ok(Some(Self {
            world,
            settings,
            named,
        }))
    }

    /// The settings of `rule`, all that there are.
    fn settings(&self, rule: Rule) -> TestResult<Vec<Setting>> {
        let fields = self.settings.get(rule.table_name).ok_or(rule.table_name)?;
        let settings = fields.iter().map(|field| self.setting(rule, field));
        Ok(settings.collect::<Option<_>>().ok_or(rule.table_name)?)
    }

    fn setting(&self, rule: Rule, field: &str) -> Option<Setting> {
        let signal = match field {
            "alertSeverities" => "Alert",
            "services" | "serviceLabels" | "serviceNamePattern" => "Trace",
            field if field.starts_with("cloudSaving") => "CloudSaving",
            field if field.starts_with("data") => "DataSecurityIssue",
            _ => "Incident",
        };
        let mut lists = rule.relations().iter();
        if let Some(list) = lists.find(|list| list.property_name == field) {
            let ids = self.named.get(list.target_table)?;
            return Some(Setting {
                field: list.property_name,
                compared: "HasAnyOf",
                turned_round: "HasNoneOf",
                says: ids.map(|id| (json!([id]), records(&[id]))),
                empty: json!([]),
                signal,
            });
        }
        let column = rule.find_column(field)?;
        let words = match field {
            "dataSecurityChecks" => Some(["weak-tls", "no-backups"]),
            "dataSecurityCheckGroups" => Some(["Encryption", "Recovery"]),
            "dataSecuritySeverities" => Some(["Critical", "High"]),
            "dataStoreSensitivities" => Some(["Restricted", "Internal"]),
            "dataStoreKinds" => Some(["PostgreSQL", "MySQL"]),
            "dataStoreEnvironments" => Some(["Production", "Staging"]),
            "dataStoreProviders" | "cloudSavingProviders" => Some(["aws", "gcp"]),
            "dataCategories" => Some(["Financial", "Health"]),
            "cloudSavingActionGroups" => Some(["Stop", "Resize"]),
            "cloudSavingEnvironments" => Some(["NonProduction", "Unknown"]),
            _ => None,
        };
        let (compared, turned_round, says) = match (words, field) {
            (Some(words), _) => ("HasAnyOf", "HasNoneOf", words.map(|word| json!([word]))),
            (None, "monitorType") => (
                "Equals",
                "NotEquals",
                ["Website", "Ping"].map(|text| json!(text)),
            ),
            (None, field) => {
                let texts = match field {
                    "subnetCidr" | "ipMatchTarget" => ["10.1.0.0/16", "10.2.0.0/16"],
                    "sysObjectIdPattern" => ["1.3.6.1.4.1.9", "1.3.6.1.4.1.11"],
                    _ => ["^web", "*db*"],
                };
                let texts = texts.map(|text| json!(text));
                ("MatchesPattern", "DoesNotMatchPattern", texts)
            }
        };
        Some(Setting {
            field: column.name,
            compared,
            turned_round,
            says: says.map(|says| (says.clone(), says)),
            empty: Value::Null,
            signal,
        })
    }

    /// Stores a rule that goes by `criteria`, as the Dashboard leaves one: its settings are empty.
    async fn add(&self, rule: Rule, signal: &str, criteria: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut row = any_record(rule, id, self.world.project, |column| !column.nullable);
        // The conditions of a reminder rule say whether it is on.
        if criteria.get("isEnabled").is_some() {
            row.insert("isEnabled".to_string(), Value::Null);
        }
        row.insert("criteria".to_string(), criteria);
        if rule.find_column("triggerEntityType").is_some() {
            row.insert("triggerEntityType".to_string(), json!(signal));
        }
        store_record(&self.world.pool, rule.table_name, &row).await?;
        Ok(id)
    }

    /// Writes `data` to the rule `id` with an API key, as Terraform does.
    async fn write(&self, rule: Rule, id: Uuid, data: Value) -> Result<u64, DbError> {
        let api = self.world.as_api_key();
        self.world.update(rule.table_name, &[id], data, &api).await
    }

    /// Changes the entries of one list of the rule `id` (`addToList`, `removeFromList`).
    async fn change_list(
        &self,
        rule: Rule,
        id: Uuid,
        list: &str,
        change: ListChange,
    ) -> Result<u64, DbError> {
        let mut update_by = UpdateBy::by_id(id, Map::new(), self.world.as_api_key());
        update_by.list_changes = Some(ListChanges::from([(list.to_string(), change)]));
        self.world.svc.update_by(rule, update_by).await
    }

    /// The conditions of the rule `id`, and its settings but for the empty ones.
    async fn read(&self, rule: Rule, id: Uuid) -> TestResult<(Value, BTreeMap<String, Value>)> {
        let mut select = Map::from_iter([("criteria".to_string(), json!(true))]);
        for setting in self.settings(rule)? {
            let is_list = setting.empty.is_array();
            let read = if is_list {
                json!({ "_id": true })
            } else {
                json!(true)
            };
            select.insert(setting.field.to_string(), read);
        }
        let root = InteractionProps::root();
        let service = &self.world.svc;
        let read = service
            .find_one_by_id(rule, id, Some(&select), &root)
            .await?;
        let mut read = read.ok_or("the rule is gone")?;
        let criteria = read.remove("criteria").unwrap_or_default();
        read.remove("_id");
        read.retain(|_, value| !value.is_null() && *value != json!([]) && *value != "");
        Ok((criteria, read.into_iter().collect()))
    }
}

fn kind(name: &str) -> TestResult<Rule> {
    Ok(find_table(name).ok_or_else(|| format!("there is no {name}"))?)
}

/// Settings by their names, as they are read.
fn settings<const N: usize>(settings: [(&str, Value); N]) -> BTreeMap<String, Value> {
    settings
        .map(|(field, says)| (field.to_string(), says))
        .into()
}

/// Whichever setting is written to a rule that has conditions, it counts, with what they say of
/// the others. Written as the conditions say it already, it changes nothing. A change that settings
/// cannot say is refused, in words that name the conditions.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_setting_written_to_any_rule_with_conditions_counts() -> TestResult {
    let rules = ou_testkit::or_skip!(Rules::new().await?);
    let mut wrong: Vec<String> = Vec::new();
    let mut kinds = 0;
    for rule in every_rule() {
        kinds += 1;
        let all = rules.settings(rule)?;
        for (at, setting) in all.iter().enumerate() {
            let others = all[at + 1..].iter().chain(&all[..at]);
            let other = others
                .into_iter()
                .find(|other| other.signal == setting.signal);
            let conditions = |compared: &str| {
                let mut conditions = vec![setting.condition(compared, 0)];
                conditions.extend(other.map(|other| other.condition(other.compared, 0)));
                criteria_of(rule, &conditions)
            };
            let says = |which: usize| {
                let mut says = settings([(setting.field, setting.says(which).clone())]);
                says.extend(other.map(|other| (other.field.to_string(), other.says(0).clone())));
                says
            };
            let mut found = |what: &str, is_right: bool, found: String| {
                if !is_right {
                    wrong.push(format!(
                        "{}.{} {what}: {found}",
                        rule.table_name, setting.field
                    ));
                }
            };

            let given = conditions(setting.compared);
            let id = rules.add(rule, setting.signal, given.clone()).await?;
            let same = json!({ setting.field: setting.says(0) });
            let wrote = rules.write(rule, id, same).await;
            let read = rules.read(rule, id).await?;
            found(
                "as it is",
                read == (given, says(0)),
                format!("{wrote:?} {read:?}"),
            );

            let another = json!({ setting.field: setting.says(1) });
            let wrote = rules.write(rule, id, another.clone()).await;
            let read = rules.read(rule, id).await?;
            found(
                "as another",
                read == (Value::Null, says(1)),
                format!("{wrote:?} {read:?}"),
            );

            let given = conditions(setting.turned_round);
            let id = rules.add(rule, setting.signal, given.clone()).await?;
            let refused = refusal(rules.write(rule, id, another).await);
            let read = rules.read(rule, id).await?;
            found(
                "turned round",
                refused.contains("Send criteria") && read == (given, settings([])),
                format!("{refused} {read:?}"),
            );
        }
    }
    assert!(kinds > 90, "{kinds} kinds of rule were found");
    assert!(
        wrong.is_empty(),
        "{} are wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    Ok(())
}

/// Conditions that a rule is given take the place of its settings, which say the same from then on
/// or nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conditions_given_to_any_rule_leave_no_other_setting_beside_them() -> TestResult {
    let rules = ou_testkit::or_skip!(Rules::new().await?);
    let mut wrong: Vec<String> = Vec::new();
    for rule in every_rule() {
        let all = rules.settings(rule)?;
        let setting = all.first().ok_or(rule.table_name)?;
        for (compared, can_say_it) in [(setting.compared, true), (setting.turned_round, false)] {
            let id = rules.add(rule, setting.signal, Value::Null).await?;
            let given = criteria_of(rule, &[setting.condition(compared, 1)]);
            let mut sent = json!({ "criteria": given });
            // An older Dashboard sends every setting empty beside them, and one that never matches.
            if !can_say_it {
                for other in &all {
                    let is_pattern = other.compared == "MatchesPattern";
                    let empty = if is_pattern {
                        json!(NEVER_MATCHES)
                    } else {
                        other.empty.clone()
                    };
                    sent[other.field] = empty;
                }
            }
            let by_settings = json!({ setting.field: setting.says(0) });
            let wrote = [
                rules.write(rule, id, by_settings).await,
                rules.write(rule, id, sent).await,
            ];
            let read = rules.read(rule, id).await?;
            let mut says = settings([(setting.field, setting.says(1).clone())]);
            says.retain(|_, _| can_say_it);
            if read != (given, says) {
                wrong.push(format!("{}: {wrote:?} {read:?}", rule.table_name));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} are wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    Ok(())
}

/// What stood beside the conditions of a rule without counting is emptied when the server is
/// updated. A rule without conditions keeps its settings.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_update_of_the_server_empties_what_stood_beside_conditions() -> TestResult {
    let rules = ou_testkit::or_skip!(Rules::new().await?);
    for (table, setting, migration) in SETTINGS_SINCE {
        let adds = format!("\"{table}\"\n    ADD COLUMN IF NOT EXISTS \"{setting}\"");
        assert!(migration.contains(&adds), "{table}.{setting}");
    }
    let mut stored = Vec::new();
    for rule in every_rule() {
        let table = rule.table_name;
        let mut all = rules.settings(rule)?;
        all.retain(|setting| {
            let mut since = SETTINGS_SINCE.iter();
            !since.any(|(kind, field, _)| *kind == table && *field == setting.field)
        });
        for given in [criteria_of(rule, &[]), Value::Null] {
            let id = rules.add(rule, "Incident", given.clone()).await?;
            for setting in &all {
                let limits = lists_of(table);
                let sql = match limits.iter().find(|limit| limit.list == setting.field) {
                    Some(limit) => format!(
                        r#"INSERT INTO "{}" ("{}", "{}") SELECT $1, ($2::jsonb -> 0 ->> '_id')::uuid"#,
                        limit.join_table, limit.rule_column, limit.record_column
                    ),
                    None if setting.says(0).is_array() => {
                        format!(
                            r#"UPDATE "{table}" SET "{}" = $2 WHERE "_id" = $1"#,
                            setting.field
                        )
                    }
                    None => format!(
                        r#"UPDATE "{table}" SET "{}" = $2::jsonb #>> '{{}}' WHERE "_id" = $1"#,
                        setting.field
                    ),
                };
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(id)
                    .bind(setting.says(0))
                    .execute(&rules.world.pool)
                    .await?;
            }
            stored.push((rule, id, given.is_null().then_some(all.len())));
        }
    }
    // One that was interrupted runs it again.
    for _ in 0..2 {
        sqlx::raw_sql(EMPTY_SETTINGS)
            .execute(&rules.world.pool)
            .await?;
    }
    for (rule, id, kept) in stored {
        let (_, left) = rules.read(rule, id).await?;
        let name = rule.table_name;
        assert_eq!(left.len(), kept.unwrap_or_default(), "{name}: {left:?}");
    }
    Ok(())
}

/// Hosts named `db-...` that carry `label`.
fn databases(label: Uuid) -> Value {
    criteria(&[
        condition("hostNamePattern", "MatchesPattern", json!("^db-")),
        condition("hostLabels", "HasAnyOf", json!([label])),
    ])
}

/// A label rule that Terraform made, and that somebody changes in the Dashboard.
#[tokio::test]
async fn a_label_rule_goes_by_what_was_written_last() -> TestResult {
    let rules = ou_testkit::or_skip!(Rules::new().await?);
    let rule = kind("HostLabelRule")?;
    let [label, other] = rules.named["Label"];
    let made = json!({
        "name": "Databases",
        "labelsToAdd": records(&[other]),
        "hostNamePattern": "^db-",
        "projectId": rules.world.project,
    });
    let api = rules.world.as_api_key();
    let id = rules.world.create("HostLabelRule", made, &api).await?;

    // The Dashboard adds a condition. Terraform reads what the rule goes by, in its own words.
    let given = databases(label);
    rules.write(rule, id, json!({ "criteria": given })).await?;
    let says = settings([
        ("hostNamePattern", json!("^db-")),
        ("hostLabels", records(&[label])),
    ]);
    assert_eq!(rules.read(rule, id).await?, (given.clone(), says.clone()));

    // An apply of its file, which leaves the label to whoever set it.
    let apply = json!({ "hostNamePattern": "^web-" });
    rules.write(rule, id, apply).await?;
    let applied = settings([
        ("hostNamePattern", json!("^web-")),
        ("hostLabels", records(&[label])),
    ]);
    assert_eq!(rules.read(rule, id).await?, (Value::Null, applied));

    // A setting that is emptied no longer limits the rule.
    rules.write(rule, id, json!({ "criteria": given })).await?;
    rules.write(rule, id, json!({ "hostLabels": [] })).await?;
    let without = settings([("hostNamePattern", json!("^db-"))]);
    assert_eq!(rules.read(rule, id).await?, (Value::Null, without));

    // One that shows nothing of the condition says nothing of it when it is sent empty.
    let id = rules.add(rule, "", given.clone()).await?;
    let refused = refusal(rules.write(rule, id, json!({ "hostLabels": [] })).await);
    assert_eq!(refused, "hostLabels is empty already: what limits this rule by it is a condition in criteria. Send criteria without that condition, or leave hostLabels out.");
    let nothing_new = json!({ "name": "Databases", "hostDescriptionPattern": null });
    rules.write(rule, id, nothing_new).await?;
    assert_eq!(rules.read(rule, id).await?, (given, settings([])));
    Ok(())
}

/// An on-call rule: the page that somebody asks for with a script is not left out, and what
/// limits the rule is not lost.
#[tokio::test]
async fn an_on_call_rule_goes_by_what_was_written_last() -> TestResult {
    let rules = ou_testkit::or_skip!(Rules::new().await?);
    let rule = kind("IncidentOnCallRule")?;
    let [severity, other] = rules.named["IncidentSeverity"];
    let title = condition("incidentTitlePattern", "Contains", json!("checkout (eu)"));
    let severe = condition("incidentSeverities", "HasAnyOf", json!([severity]));
    let id = rules
        .add(rule, "", criteria(&[title.clone(), severe]))
        .await?;
    let change = json!({ "incidentSeverities": records(&[other]) });
    rules.write(rule, id, change.clone()).await?;
    let says = settings([
        ("incidentTitlePattern", json!(r"checkout \(eu\)")),
        ("incidentSeverities", records(&[other])),
    ]);
    assert_eq!(rules.read(rule, id).await?, (Value::Null, says));

    let label = condition("incidentLabels", "HasNoneOf", json!(rules.named["Label"]));
    let given = criteria(&[title, label]);
    let id = rules.add(rule, "", given.clone()).await?;
    let refused = refusal(rules.write(rule, id, change.clone()).await);
    assert_eq!(refused, "This rule goes by its criteria, which its settings cannot say: with incidentSeverities alone it would lose the rest of what it applies to. Send criteria with the conditions the rule should have, or send criteria as null together with every setting it should go by.");
    assert_eq!(rules.read(rule, id).await?, (given, settings([])));
    // As the refusal says.
    let mut instead = change;
    instead["criteria"] = Value::Null;
    rules.write(rule, id, instead).await?;
    let says = settings([("incidentSeverities", records(&[other]))]);
    assert_eq!(rules.read(rule, id).await?, (Value::Null, says));
    Ok(())
}

/// Conditions and settings in one write are held to each other.
#[tokio::test]
async fn conditions_and_settings_in_one_write_say_the_same() -> TestResult {
    let rules = ou_testkit::or_skip!(Rules::new().await?);
    let rule = kind("HostLabelRule")?;
    let [label, other] = rules.named["Label"];
    let (given, api) = (databases(label), rules.world.as_api_key());
    let create = |data: Value| {
        let mut data = data;
        data["name"] = json!(Uuid::new_v4());
        data["labelsToAdd"] = records(&[other]);
        data["projectId"] = json!(rules.world.project);
        rules.world.create("HostLabelRule", data, &api)
    };
    let both = json!({ "criteria": given, "hostNamePattern": "^db-" });
    let id = create(both.clone()).await?;
    let says = settings([
        ("hostNamePattern", json!("^db-")),
        ("hostLabels", records(&[label])),
    ]);
    assert_eq!(rules.read(rule, id).await?, (given.clone(), says.clone()));

    let differ = "criteria and hostNamePattern say different things about what this rule applies to. Send only one of them: criteria, or the settings with criteria as null.";
    let mut another = both.clone();
    another["hostNamePattern"] = json!("^web-");
    // One setting says the same as the conditions, and one that it may be any label.
    let mut wider = both;
    wider["hostLabels"] = json!([]);
    for data in [another, wider] {
        assert_eq!(refusal(create(data.clone()).await), differ, "{data}");
        assert_eq!(refusal(rules.write(rule, id, data).await), differ);
    }
    // What can never match is refused as that.
    let broken = json!({ "criteria": { "schemaVersion": 1 }, "hostNamePattern": "^db-" });
    let refused = refusal(create(broken).await);
    assert!(
        !refused.contains("different things") && refused.contains("ule criteria"),
        "{refused}"
    );
    assert_eq!(rules.read(rule, id).await?, (given.clone(), says));

    // Settings sent empty with conditions stay so, whatever these say.
    let emptied = json!({ "criteria": given, "hostNamePattern": NEVER_MATCHES, "hostLabels": [] });
    let id = create(emptied.clone()).await?;
    assert_eq!(rules.read(rule, id).await?, (given.clone(), settings([])));
    rules.write(rule, id, emptied).await?;
    assert_eq!(rules.read(rule, id).await?, (given.clone(), settings([])));
    // By itself, the pattern that never matches says nothing of them.
    let shadow = json!({ "hostNamePattern": NEVER_MATCHES });
    rules.write(rule, id, shadow).await?;
    let kept = settings([("hostNamePattern", json!(NEVER_MATCHES))]);
    assert_eq!(rules.read(rule, id).await?, (given, kept));
    Ok(())
}

/// Conditions are taken off a rule with the settings it goes by from then on.
#[tokio::test]
async fn a_rule_loses_its_conditions_only_for_settings() -> TestResult {
    let rules = ou_testkit::or_skip!(Rules::new().await?);
    let rule = kind("HostLabelRule")?;
    let [label, _] = rules.named["Label"];
    let given = databases(label);
    let id = rules.add(rule, "", given.clone()).await?;
    let taken_off = json!({ "criteria": null });
    let refused = refusal(rules.write(rule, id, taken_off.clone()).await);
    assert_eq!(refused, "Without its criteria this rule would have nothing to go by: its settings are empty. Send the settings it should go by together with criteria as null. If it should apply to everything, send criteria with no filters.");
    assert_eq!(rules.read(rule, id).await?, (given.clone(), settings([])));

    // It has the settings, and goes by them.
    let same = json!({ "hostNamePattern": "^db-" });
    rules.write(rule, id, same).await?;
    rules.write(rule, id, taken_off.clone()).await?;
    let says = settings([
        ("hostNamePattern", json!("^db-")),
        ("hostLabels", records(&[label])),
    ]);
    assert_eq!(rules.read(rule, id).await?, (Value::Null, says));

    // It is sent them, or that it has none.
    for (data, left) in [
        (
            json!({ "criteria": null, "hostNamePattern": "^web-" }),
            settings([("hostNamePattern", json!("^web-"))]),
        ),
        (json!({ "criteria": null, "hostLabels": [] }), settings([])),
    ] {
        let id = rules.add(rule, "", given.clone()).await?;
        rules.write(rule, id, data).await?;
        assert_eq!(rules.read(rule, id).await?, (Value::Null, left));
    }
    // Conditions that limit it by nothing are nothing to lose.
    let id = rules.add(rule, "", criteria(&[])).await?;
    rules.write(rule, id, taken_off).await?;
    assert_eq!(rules.read(rule, id).await?, (Value::Null, settings([])));
    Ok(())
}

/// The entries of a list are added to what the rule goes by, and taken off it.
#[tokio::test]
async fn entries_change_the_list_a_rule_goes_by() -> TestResult {
    let rules = ou_testkit::or_skip!(Rules::new().await?);
    let rule = kind("HostLabelRule")?;
    let [label, other] = rules.named["Label"];
    let labels = |ids: &[Uuid]| {
        let mut ids = ids.to_vec();
        ids.sort();
        settings([
            ("hostNamePattern", json!("^db-")),
            ("hostLabels", records(&ids)),
        ])
    };
    let add = |id: Uuid| ListChange {
        add: vec![id],
        remove: Vec::new(),
    };
    let remove = |id: Uuid| ListChange {
        add: Vec::new(),
        remove: vec![id],
    };
    let list = "hostLabels";
    for (change, left) in [
        (add(other), labels(&[label, other])),
        (
            remove(label),
            settings([("hostNamePattern", json!("^db-"))]),
        ),
    ] {
        let id = rules.add(rule, "", databases(label)).await?;
        rules.change_list(rule, id, list, change).await?;
        let (given, mut read) = rules.read(rule, id).await?;
        if let Some(Value::Array(read)) = read.get_mut(list) {
            read.sort_by_key(ToString::to_string);
        }
        assert_eq!((given, read), (Value::Null, left));
    }
    // What the list has already is no change.
    let id = rules.add(rule, "", databases(label)).await?;
    rules.change_list(rule, id, list, add(label)).await?;
    let read = rules.read(rule, id).await?;
    assert_eq!(read, (databases(label), labels(&[label])));
    Ok(())
}

/// A record that a condition names and that is gone is left out of the settings. A condition on
/// nothing else matches no record, which settings cannot say.
#[tokio::test]
async fn a_record_that_is_gone_is_in_no_setting() -> TestResult {
    let rules = ou_testkit::or_skip!(Rules::new().await?);
    let rule = kind("HostLabelRule")?;
    let [label, _] = rules.named["Label"];
    let gone = Uuid::new_v4();
    let change = json!({ "hostNamePattern": "^db-" });
    let of = |labels: &[Uuid]| criteria(&[condition("hostLabels", "HasAnyOf", json!(labels))]);
    let id = rules.add(rule, "", of(&[label, gone])).await?;
    rules.write(rule, id, change.clone()).await?;
    let says = settings([
        ("hostNamePattern", json!("^db-")),
        ("hostLabels", records(&[label])),
    ]);
    assert_eq!(rules.read(rule, id).await?, (Value::Null, says));

    let id = rules.add(rule, "", of(&[gone])).await?;
    let refused = refusal(rules.write(rule, id, change).await);
    assert!(
        refused.contains("which its settings cannot say"),
        "{refused}"
    );
    assert_eq!(rules.read(rule, id).await?, (of(&[gone]), settings([])));
    Ok(())
}

/// Whether a reminder rule is on, its conditions said: it stays as it was when they go.
#[tokio::test]
async fn a_reminder_rule_stays_on_or_off_without_its_conditions() -> TestResult {
    let rules = ou_testkit::or_skip!(Rules::new().await?);
    let rule = kind("IncidentReminderRule")?;
    let [severity, other] = rules.named["IncidentSeverity"];
    for is_on in [true, false] {
        let mut given = criteria(&[condition(
            "incidentSeverities",
            "HasAnyOf",
            json!([severity]),
        )]);
        given["isEnabled"] = json!(is_on);
        let id = rules.add(rule, "", criteria_of(rule, &[])).await?;
        rules.write(rule, id, json!({ "criteria": given })).await?;
        let change = json!({ "incidentSeverities": records(&[other]) });
        rules.write(rule, id, change).await?;
        let says = settings([("incidentSeverities", records(&[other]))]);
        assert_eq!(rules.read(rule, id).await?, (Value::Null, says));
        let stored = rules
            .world
            .stored(rule.table_name, "isEnabled", &[id])
            .await?;
        assert_eq!(stored, [json!(is_on)]);
    }
    Ok(())
}

/// One write to several rules means the same for each, or is refused.
#[tokio::test]
async fn one_write_changes_only_rules_that_apply_to_the_same() -> TestResult {
    let rules = ou_testkit::or_skip!(Rules::new().await?);
    let rule = kind("HostLabelRule")?;
    let [label, other] = rules.named["Label"];
    let api = rules.world.as_api_key();
    let mut ids = Vec::new();
    for label in [label, label, other] {
        ids.push(rules.add(rule, "", databases(label)).await?);
    }
    let change = json!({ "hostNamePattern": "^web-" });
    let write = |ids: &[Uuid], data: Value| {
        let ids = ids.to_vec();
        let (rules, api) = (&rules, &api);
        async move { rules.world.update("HostLabelRule", &ids, data, api).await }
    };
    let refused = refusal(write(&ids, change.clone()).await);
    assert!(
        refused.contains("Change what they apply to one rule at a time."),
        "{refused}"
    );
    assert_eq!(write(&ids[..2], change).await?, 2);
    for id in &ids[..2] {
        let says = settings([
            ("hostNamePattern", json!("^web-")),
            ("hostLabels", records(&[label])),
        ]);
        assert_eq!(rules.read(rule, *id).await?, (Value::Null, says));
    }
    // Conditions say what every rule applies to, whatever each went by.
    let given = databases(other);
    assert_eq!(write(&ids, json!({ "criteria": given })).await?, 3);
    for id in ids {
        assert_eq!(rules.read(rule, id).await?, (given.clone(), settings([])));
    }
    Ok(())
}
