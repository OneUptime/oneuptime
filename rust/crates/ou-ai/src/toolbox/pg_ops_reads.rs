//! Node/MCP-parity operational PostgreSQL read tools on [`PgClickHouseToolExecutor`] (`#16581`):
//! `query_on_call_policies`, `get_on_call_status`, `query_on_call_pages`,
//! `query_cloud_resource`, `query_cloud_accounts`, `query_scheduled_maintenance`,
//! `query_status_pages`, `query_status_page_announcements`, `query_runbooks`,
//! `query_workflows`, and `query_teams`.
//!
//! Every tool runs through [`PgClickHouseToolExecutor::pg_reader`], so both viewer-scoped
//! Ask AI / Investigation Evidence calls and project-scoped autonomous investigation runs
//! execute the exact same full-fidelity queries, filters, pagination, and relations.

use std::collections::{HashMap, HashSet};

use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::{InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::action_tools::{format_db_error, pg_table};
use super::pg_viewer_reads::{
    is_rbac_refusal, pg_bool, pg_i64, pg_plain, pg_select_cols, pg_sort, pg_str, pg_timestamp,
    pg_uuid,
};
use super::*;
use crate::agentic::ToolExecutionOutcome;

const TEST_PAGE_EVENT_TYPE: &str = "Test Page";
const NO_ONE_ON_CALL: &str = "No one is on call";

fn arg_skip(args: &Value) -> u64 {
    args.get("skip")
        .and_then(Value::as_i64)
        .map(|s| s.clamp(0, 500) as u64)
        .unwrap_or(0)
}

fn related_obj<'a>(row: &'a PgRow, key: &str) -> Option<&'a Map<String, Value>> {
    row.get(key).and_then(Value::as_object)
}

fn related_str(row: &PgRow, relation: &str, key: &str) -> Option<String> {
    let obj = related_obj(row, relation)?;
    let val = obj.get(key)?;
    match val.as_object() {
        Some(wrapped) if wrapped.contains_key("_type") => wrapped
            .get("value")
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => val.as_str().map(str::to_string),
    }
}

fn person_label(row: &PgRow, relation: &str) -> Option<String> {
    related_str(row, relation, "name")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| related_str(row, relation, "email"))
        .or_else(|| related_str(row, relation, "_id"))
}

fn related_names(row: &PgRow, relation: &str) -> Vec<String> {
    row.get(relation)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.get("name")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                })
                .collect()
        })
        .unwrap_or_default()
}

fn contains_ci(haystack: Option<&str>, needle: &str) -> bool {
    haystack.is_some_and(|h| {
        h.to_ascii_lowercase()
            .contains(&needle.to_ascii_lowercase())
    })
}

#[derive(Default)]
struct PolicyEscalationData {
    rules: Vec<PgRow>,
    users: Vec<PgRow>,
    teams: Vec<PgRow>,
    schedules: Vec<PgRow>,
}

impl PolicyEscalationData {
    async fn load(
        service: &PgService,
        props: &InteractionProps,
        project_id: Uuid,
        policy_ids: &[String],
    ) -> Result<Self, String> {
        if policy_ids.is_empty() {
            return Ok(Self::default());
        }
        let mk_query = || {
            let mut q = Map::new();
            q.insert("projectId".to_string(), json!(project_id.to_string()));
            q.insert(
                "onCallDutyPolicyId".to_string(),
                json!({ "_type": "Includes", "value": policy_ids }),
            );
            q
        };
        let named = json!({ "_id": true, "name": true });
        let rules_sel = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("name".to_string(), json!(true)),
            ("order".to_string(), json!(true)),
            ("escalateAfterInMinutes".to_string(), json!(true)),
            ("onCallDutyPolicyId".to_string(), json!(true)),
        ]);
        let user_sel = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("onCallDutyPolicyEscalationRuleId".to_string(), json!(true)),
            (
                "user".to_string(),
                json!({ "_id": true, "name": true, "email": true }),
            ),
        ]);
        let team_sel = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("onCallDutyPolicyEscalationRuleId".to_string(), json!(true)),
            ("team".to_string(), named.clone()),
        ]);
        let sched_sel = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("onCallDutyPolicyEscalationRuleId".to_string(), json!(true)),
            ("onCallDutyPolicyScheduleId".to_string(), json!(true)),
            ("pageNextInRotation".to_string(), json!(true)),
            ("onCallDutyPolicySchedule".to_string(), named),
        ]);
        let order_sort = pg_sort("order", "ASC");

        let rules = service
            .find_by(
                pg_table("OnCallDutyPolicyEscalationRule")?,
                mk_query(),
                Some(&rules_sel),
                Some(&order_sort),
                0,
                500,
                props,
                false,
            )
            .await
            .map(|f| f.rows)
            .unwrap_or_default();
        let users = service
            .find_by(
                pg_table("OnCallDutyPolicyEscalationRuleUser")?,
                mk_query(),
                Some(&user_sel),
                None,
                0,
                500,
                props,
                false,
            )
            .await
            .map(|f| f.rows)
            .unwrap_or_default();
        let teams = service
            .find_by(
                pg_table("OnCallDutyPolicyEscalationRuleTeam")?,
                mk_query(),
                Some(&team_sel),
                None,
                0,
                500,
                props,
                false,
            )
            .await
            .map(|f| f.rows)
            .unwrap_or_default();
        let schedules = service
            .find_by(
                pg_table("OnCallDutyPolicyEscalationRuleSchedule")?,
                mk_query(),
                Some(&sched_sel),
                None,
                0,
                500,
                props,
                false,
            )
            .await
            .map(|f| f.rows)
            .unwrap_or_default();

        Ok(Self {
            rules,
            users,
            teams,
            schedules,
        })
    }

    fn rules_of<'a>(&'a self, policy_id: &'a str) -> Vec<&'a PgRow> {
        self.rules
            .iter()
            .filter(|r| {
                pg_str(r, "onCallDutyPolicyId").is_some_and(|id| id.eq_ignore_ascii_case(policy_id))
            })
            .collect()
    }

    fn format_chain(&self, policy_id: &str) -> String {
        let rules = self.rules_of(policy_id);
        if rules.is_empty() {
            return "No escalation rules configured".to_string();
        }
        rules
            .iter()
            .map(|rule| {
                let rule_id = pg_str(rule, "_id").unwrap_or_default();
                let order = pg_i64(rule, "order")
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "?".to_string());
                let name = pg_str(rule, "name").unwrap_or_else(|| "Unnamed rule".to_string());
                let users: Vec<String> = self
                    .users
                    .iter()
                    .filter(|u| {
                        pg_str(u, "onCallDutyPolicyEscalationRuleId")
                            .is_some_and(|rid| rid.eq_ignore_ascii_case(&rule_id))
                    })
                    .filter_map(|u| person_label(u, "user"))
                    .collect();
                let teams: Vec<String> = self
                    .teams
                    .iter()
                    .filter(|t| {
                        pg_str(t, "onCallDutyPolicyEscalationRuleId")
                            .is_some_and(|rid| rid.eq_ignore_ascii_case(&rule_id))
                    })
                    .filter_map(|t| related_str(t, "team", "name"))
                    .collect();
                let schedules: Vec<String> = self
                    .schedules
                    .iter()
                    .filter(|s| {
                        pg_str(s, "onCallDutyPolicyEscalationRuleId")
                            .is_some_and(|rid| rid.eq_ignore_ascii_case(&rule_id))
                    })
                    .map(|s| {
                        let sname = related_str(s, "onCallDutyPolicySchedule", "name")
                            .unwrap_or_else(|| "Unknown schedule".to_string());
                        if pg_bool(s, "pageNextInRotation") == Some(true) {
                            format!("{sname} (next in rotation)")
                        } else {
                            sname
                        }
                    })
                    .collect();
                let mut parts = Vec::new();
                if !users.is_empty() {
                    parts.push(format!("users [{}]", users.join(", ")));
                }
                if !teams.is_empty() {
                    parts.push(format!("teams [{}]", teams.join(", ")));
                }
                if !schedules.is_empty() {
                    parts.push(format!("schedules [{}]", schedules.join(", ")));
                }
                let targets = if parts.is_empty() {
                    "no targets".to_string()
                } else {
                    parts.join(", ")
                };
                let esc = pg_i64(rule, "escalateAfterInMinutes")
                    .filter(|&m| m > 0)
                    .map(|m| format!(" (escalates after {m}m)"))
                    .unwrap_or_default();
                format!("{order}. {name}: {targets}{esc}")
            })
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

fn schedule_roster_select() -> Map<String, Value> {
    let person = json!({ "_id": true, "name": true, "email": true });
    Map::from_iter([
        ("_id".to_string(), json!(true)),
        ("name".to_string(), json!(true)),
        ("description".to_string(), json!(true)),
        ("currentUserIdOnRoster".to_string(), json!(true)),
        ("nextUserIdOnRoster".to_string(), json!(true)),
        ("currentUserOnRoster".to_string(), person.clone()),
        ("nextUserOnRoster".to_string(), person),
        ("rosterStartAt".to_string(), json!(true)),
        ("rosterHandoffAt".to_string(), json!(true)),
        ("rosterNextStartAt".to_string(), json!(true)),
    ])
}

async fn resolve_layer_fallback_users(
    service: &PgService,
    props: &InteractionProps,
    project_id: Uuid,
    schedule_ids: &[String],
) -> HashMap<String, (Option<String>, Option<String>, Option<String>)> {
    let mut out = HashMap::new();
    if schedule_ids.is_empty() {
        return out;
    }
    let Ok(layer_table) = pg_table("OnCallDutyPolicyScheduleLayerUser") else {
        return out;
    };
    let mut q = Map::new();
    q.insert("projectId".to_string(), json!(project_id.to_string()));
    q.insert(
        "onCallDutyPolicyScheduleId".to_string(),
        json!({ "_type": "Includes", "value": schedule_ids }),
    );
    let sel = Map::from_iter([
        ("onCallDutyPolicyScheduleId".to_string(), json!(true)),
        ("userId".to_string(), json!(true)),
        ("order".to_string(), json!(true)),
        (
            "user".to_string(),
            json!({ "_id": true, "name": true, "email": true }),
        ),
    ]);
    let sort = pg_sort("order", "ASC");
    let Ok(found) = service
        .find_by(
            layer_table,
            q,
            Some(&sel),
            Some(&sort),
            0,
            500,
            props,
            false,
        )
        .await
    else {
        return out;
    };
    type LayerUsers = Vec<(Option<String>, Option<String>)>;
    let mut by_sched: HashMap<String, LayerUsers> = HashMap::new();
    for row in &found.rows {
        let Some(sid) = pg_str(row, "onCallDutyPolicyScheduleId") else {
            continue;
        };
        let uid = pg_str(row, "userId").or_else(|| related_str(row, "user", "_id"));
        let uname = person_label(row, "user");
        by_sched
            .entry(sid.to_lowercase())
            .or_default()
            .push((uid, uname));
    }
    for (sid, users) in by_sched {
        if let Some((cur_id, cur_name)) = users.first() {
            let next_name = users.get(1).and_then(|(_, n)| n.clone());
            out.insert(sid, (cur_id.clone(), cur_name.clone(), next_name));
        }
    }
    out
}

fn format_schedule_status_row(
    schedule: &PgRow,
    source: String,
    fallback: Option<&(Option<String>, Option<String>, Option<String>)>,
) -> Value {
    let id = pg_str(schedule, "_id").unwrap_or_default();
    let name = pg_str(schedule, "name").unwrap_or_default();
    let mut on_call_name = person_label(schedule, "currentUserOnRoster");
    let mut on_call_uid = pg_str(schedule, "currentUserIdOnRoster")
        .or_else(|| related_str(schedule, "currentUserOnRoster", "_id"));
    let mut next_up = person_label(schedule, "nextUserOnRoster");

    if on_call_name.is_none() && on_call_uid.is_none() {
        if let Some((fb_uid, fb_name, fb_next)) = fallback {
            on_call_uid = fb_uid.clone();
            on_call_name = fb_name.clone();
            if next_up.is_none() {
                next_up = fb_next.clone();
            }
        }
    }

    json!({
        "id": id,
        "scheduleId": id,
        "name": name,
        "source": source,
        "onCallNow": on_call_name.unwrap_or_else(|| NO_ONE_ON_CALL.to_string()),
        "onCallUserId": on_call_uid,
        "onCallSince": pg_timestamp(schedule, "rosterStartAt"),
        "handsOffAt": pg_timestamp(schedule, "rosterHandoffAt"),
        "nextUp": next_up,
        "nextStartsAt": pg_timestamp(schedule, "rosterNextStartAt"),
    })
}

impl PgClickHouseToolExecutor {
    /// `query_on_call_policies`: lists non-archived on-call policies (or one by `onCallPolicyId`)
    /// with ordered escalation chains (`#16581`).
    pub(super) async fn tool_query_on_call_policies(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("OnCallDutyPolicy")?;

        if let Some(policy_id) = arg_uuid(args, "onCallPolicyId") {
            let sel = Map::from_iter([
                ("_id".to_string(), json!(true)),
                ("name".to_string(), json!(true)),
                ("description".to_string(), json!(true)),
                ("repeatPolicyIfNoOneAcknowledges".to_string(), json!(true)),
                (
                    "repeatPolicyIfNoOneAcknowledgesNoOfTimes".to_string(),
                    json!(true),
                ),
                ("isArchived".to_string(), json!(true)),
                ("labels".to_string(), json!({ "name": true })),
            ]);
            let mut q = Map::new();
            q.insert("_id".to_string(), json!(policy_id.to_string()));
            q.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            let found = service
                .find_by(table, q, Some(&sel), None, 0, 1, &props, false)
                .await
                .map_err(|e| format_db_error("query_on_call_policies", e))?;
            let Some(policy) = found.rows.first() else {
                return Ok(json_outcome(json!({ "rows": [], "count": 0 }), 0));
            };
            let id_str = policy_id.to_string();
            let esc = PolicyEscalationData::load(
                &service,
                &props,
                self.caller.project_id,
                std::slice::from_ref(&id_str),
            )
            .await?;
            let row = json!({
                "id": id_str,
                "name": pg_str(policy, "name"),
                "description": pg_str(policy, "description"),
                "labels": related_names(policy, "labels"),
                "repeatsIfNoOneAcknowledges": pg_bool(policy, "repeatPolicyIfNoOneAcknowledges"),
                "repeatCount": pg_i64(policy, "repeatPolicyIfNoOneAcknowledgesNoOfTimes"),
                "escalationRuleCount": esc.rules_of(&id_str).len(),
                "escalationChain": esc.format_chain(&id_str),
                "isArchived": pg_bool(policy, "isArchived").unwrap_or(false),
            });
            return Ok(json_outcome(json!({ "rows": [row], "count": 1 }), 1));
        }

        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let skip = arg_skip(args);
        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        q.insert(
            "isArchived".to_string(),
            json!({ "_type": "EqualToOrNull", "value": false }),
        );
        let sel = pg_select_cols(&["_id", "name", "description"]);
        let sort = pg_sort("name", "ASC");
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                skip,
                limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_on_call_policies", e))?;
        let ids: Vec<String> = found.rows.iter().filter_map(|r| pg_str(r, "_id")).collect();
        let esc =
            PolicyEscalationData::load(&service, &props, self.caller.project_id, &ids).await?;
        let rows: Vec<Value> = found
            .rows
            .iter()
            .map(|r| {
                let id = pg_str(r, "_id").unwrap_or_default();
                json!({
                    "id": id,
                    "name": pg_str(r, "name"),
                    "description": pg_str(r, "description"),
                    "escalationRuleCount": esc.rules_of(&id).len(),
                    "escalationChain": esc.format_chain(&id),
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `get_on_call_status`: resolves who is currently on call for a schedule, an on-call
    /// duty policy's escalation rules, or all project schedules (`#16581`).
    pub(super) async fn tool_get_on_call_status(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let sched_table = pg_table("OnCallDutyPolicySchedule")?;
        let roster_sel = schedule_roster_select();

        if let Some(schedule_id) = arg_uuid(args, "scheduleId") {
            let mut q = Map::new();
            q.insert("_id".to_string(), json!(schedule_id.to_string()));
            q.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            let found = service
                .find_by(sched_table, q, Some(&roster_sel), None, 0, 1, &props, false)
                .await
                .map_err(|e| format_db_error("get_on_call_status", e))?;
            let fb = resolve_layer_fallback_users(
                &service,
                &props,
                self.caller.project_id,
                &[schedule_id.to_string()],
            )
            .await;
            let rows: Vec<Value> = found
                .rows
                .iter()
                .map(|s| {
                    let sid = pg_str(s, "_id").unwrap_or_default();
                    let name = pg_str(s, "name").unwrap_or_default();
                    format_schedule_status_row(
                        s,
                        format!("Schedule '{name}'"),
                        fb.get(&sid.to_lowercase()),
                    )
                })
                .collect();
            let n = rows.len();
            return Ok(json_outcome(json!({ "rows": rows, "count": n }), n));
        }

        if let Some(policy_id) = arg_uuid(args, "onCallPolicyId") {
            let pol_table = pg_table("OnCallDutyPolicy")?;
            let mut pq = Map::new();
            pq.insert("_id".to_string(), json!(policy_id.to_string()));
            pq.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            let pol_sel = pg_select_cols(&["_id", "name", "isArchived"]);
            let pol = service
                .find_by(pol_table, pq, Some(&pol_sel), None, 0, 1, &props, false)
                .await
                .map_err(|e| format_db_error("get_on_call_status", e))?
                .rows
                .into_iter()
                .next();
            let Some(policy) = pol else {
                return Ok(json_outcome(
                    json!({ "rows": [], "count": 0, "note": "On-call policy not found or not accessible." }),
                    0,
                ));
            };
            let pid_str = policy_id.to_string();
            let esc = PolicyEscalationData::load(
                &service,
                &props,
                self.caller.project_id,
                std::slice::from_ref(&pid_str),
            )
            .await?;
            let sched_ids: Vec<String> = esc
                .schedules
                .iter()
                .filter_map(|s| {
                    pg_str(s, "onCallDutyPolicyScheduleId")
                        .or_else(|| related_str(s, "onCallDutyPolicySchedule", "_id"))
                })
                .collect();
            let mut sched_map: HashMap<String, PgRow> = HashMap::new();
            if !sched_ids.is_empty() {
                let mut sq = Map::new();
                sq.insert(
                    "projectId".to_string(),
                    json!(self.caller.project_id.to_string()),
                );
                sq.insert(
                    "_id".to_string(),
                    json!({ "_type": "Includes", "value": &sched_ids }),
                );
                if let Ok(found) = service
                    .find_by(
                        sched_table,
                        sq,
                        Some(&roster_sel),
                        None,
                        0,
                        u32::try_from(sched_ids.len()).unwrap_or(50),
                        &props,
                        false,
                    )
                    .await
                {
                    for s in found.rows {
                        if let Some(sid) = pg_str(&s, "_id") {
                            sched_map.insert(sid.to_lowercase(), s);
                        }
                    }
                }
            }
            let fb =
                resolve_layer_fallback_users(&service, &props, self.caller.project_id, &sched_ids)
                    .await;

            let mut rows = Vec::new();
            for rule in esc.rules_of(&pid_str) {
                let rule_id = pg_str(rule, "_id").unwrap_or_default();
                let order = pg_i64(rule, "order")
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "?".to_string());
                for u in esc.users.iter().filter(|u| {
                    pg_str(u, "onCallDutyPolicyEscalationRuleId")
                        .is_some_and(|rid| rid.eq_ignore_ascii_case(&rule_id))
                }) {
                    rows.push(json!({
                        "source": format!("Rule {order} — direct responder"),
                        "onCallNow": person_label(u, "user").unwrap_or_else(|| "Unknown user".to_string()),
                        "onCallUserId": related_str(u, "user", "_id"),
                        "note": "Paged whenever this rule fires",
                    }));
                }
                for t in esc.teams.iter().filter(|t| {
                    pg_str(t, "onCallDutyPolicyEscalationRuleId")
                        .is_some_and(|rid| rid.eq_ignore_ascii_case(&rule_id))
                }) {
                    let tname = related_str(t, "team", "name")
                        .unwrap_or_else(|| "Unknown team".to_string());
                    rows.push(json!({
                        "source": format!("Rule {order} — team '{tname}'"),
                        "onCallNow": format!("All members of '{tname}'"),
                        "note": "Every team member is paged when this rule fires",
                    }));
                }
                for s in esc.schedules.iter().filter(|s| {
                    pg_str(s, "onCallDutyPolicyEscalationRuleId")
                        .is_some_and(|rid| rid.eq_ignore_ascii_case(&rule_id))
                }) {
                    let sid = pg_str(s, "onCallDutyPolicyScheduleId")
                        .or_else(|| related_str(s, "onCallDutyPolicySchedule", "_id"))
                        .unwrap_or_default();
                    let Some(sched) = sched_map.get(&sid.to_lowercase()) else {
                        let sname = related_str(s, "onCallDutyPolicySchedule", "name")
                            .unwrap_or_else(|| sid.clone());
                        rows.push(json!({
                            "scheduleId": sid,
                            "source": format!("Rule {order} — schedule '{sname}'"),
                            "onCallNow": "Schedule not accessible (no read access or deleted)",
                        }));
                        continue;
                    };
                    let sname = pg_str(sched, "name").unwrap_or_default();
                    let src = format!("Rule {order} — schedule '{sname}'");
                    rows.push(format_schedule_status_row(
                        sched,
                        src,
                        fb.get(&sid.to_lowercase()),
                    ));
                }
            }
            let n = rows.len();
            return Ok(json_outcome(
                json!({
                    "policyId": pid_str,
                    "policyName": pg_str(&policy, "name"),
                    "isArchived": pg_bool(&policy, "isArchived").unwrap_or(false),
                    "rows": rows,
                    "count": n,
                }),
                n,
            ));
        }

        let limit = u32::try_from(arg_limit(args, 20, 50)).unwrap_or(20);
        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        let sort = pg_sort("name", "ASC");
        let found = service
            .find_by(
                sched_table,
                q,
                Some(&roster_sel),
                Some(&sort),
                0,
                limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("get_on_call_status", e))?;
        let sids: Vec<String> = found.rows.iter().filter_map(|s| pg_str(s, "_id")).collect();
        let fb =
            resolve_layer_fallback_users(&service, &props, self.caller.project_id, &sids).await;
        let rows: Vec<Value> = found
            .rows
            .iter()
            .map(|s| {
                let sid = pg_str(s, "_id").unwrap_or_default();
                let name = pg_str(s, "name").unwrap_or_default();
                format_schedule_status_row(
                    s,
                    format!("Schedule '{name}'"),
                    fb.get(&sid.to_lowercase()),
                )
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_on_call_pages`: filters by policy/incident/alert/time window, excludes test pages,
    /// enriches with notification timeline, and filters private incidents/alerts when
    /// `shared_report_of` is set (`#16581`).
    pub(super) async fn tool_query_on_call_pages(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("OnCallDutyPolicyExecutionLog")?;
        let limit = u32::try_from(arg_limit(args, 15, 50)).unwrap_or(15);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        q.insert(
            "userNotificationEventType".to_string(),
            json!({ "_type": "NotEqual", "value": TEST_PAGE_EVENT_TYPE }),
        );
        if let Some(pid) = arg_uuid(args, "onCallPolicyId") {
            q.insert("onCallDutyPolicyId".to_string(), json!(pid.to_string()));
        }
        if let Some(iid) = arg_uuid(args, "incidentId") {
            q.insert("triggeredByIncidentId".to_string(), json!(iid.to_string()));
        }
        if let Some(aid) = arg_uuid(args, "alertId") {
            q.insert("triggeredByAlertId".to_string(), json!(aid.to_string()));
        }
        if arg_str(args, "startTime").is_some() || arg_str(args, "endTime").is_some() {
            let (start, end) = ch_time_window(args, 24 * 60);
            q.insert(
                "createdAt".to_string(),
                json!({ "_type": "InBetween", "startValue": start, "endValue": end }),
            );
        }

        let person = json!({ "_id": true, "name": true, "email": true });
        let sel = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("createdAt".to_string(), json!(true)),
            ("status".to_string(), json!(true)),
            ("statusMessage".to_string(), json!(true)),
            ("aiHoldOutcome".to_string(), json!(true)),
            ("lastExecutedEscalationRuleOrder".to_string(), json!(true)),
            ("acknowledgedAt".to_string(), json!(true)),
            ("onCallDutyPolicyId".to_string(), json!(true)),
            ("triggeredByIncidentId".to_string(), json!(true)),
            ("triggeredByAlertId".to_string(), json!(true)),
            ("triggeredByWorkflowName".to_string(), json!(true)),
            (
                "onCallDutyPolicy".to_string(),
                json!({ "_id": true, "name": true }),
            ),
            (
                "triggeredByIncident".to_string(),
                json!({ "_id": true, "title": true, "incidentNumber": true }),
            ),
            (
                "triggeredByAlert".to_string(),
                json!({ "_id": true, "title": true }),
            ),
            ("triggeredByUser".to_string(), person.clone()),
            ("acknowledgedByUser".to_string(), person.clone()),
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                skip,
                limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_on_call_pages", e))?;

        // Filter out private incidents/alerts other than the shared report subject (#16581).
        let mut private_inc_ids: HashSet<Uuid> = HashSet::new();
        let mut private_alert_ids: HashSet<Uuid> = HashSet::new();
        if let Some(subject_id) = self.caller.shared_report_of {
            let other_inc_ids: Vec<Uuid> = found
                .rows
                .iter()
                .filter_map(|l| pg_uuid(l, "triggeredByIncidentId"))
                .filter(|id| *id != subject_id)
                .collect();
            if !other_inc_ids.is_empty() {
                let ids: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "_id" FROM "Incident"
                        WHERE "projectId" = $1 AND "_id" = ANY($2)
                          AND "isPrivate" = TRUE AND "deletedAt" IS NULL"#,
                )
                .bind(self.caller.project_id)
                .bind(&other_inc_ids)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| format!("query_on_call_pages privacy check failed: {e}"))?;
                private_inc_ids.extend(ids);
            }
            let other_alert_ids: Vec<Uuid> = found
                .rows
                .iter()
                .filter_map(|l| pg_uuid(l, "triggeredByAlertId"))
                .filter(|id| *id != subject_id)
                .collect();
            if !other_alert_ids.is_empty() {
                let ids: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "_id" FROM "Alert"
                        WHERE "projectId" = $1 AND "_id" = ANY($2)
                          AND "isPrivate" = TRUE AND "deletedAt" IS NULL"#,
                )
                .bind(self.caller.project_id)
                .bind(&other_alert_ids)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| format!("query_on_call_pages privacy check failed: {e}"))?;
                private_alert_ids.extend(ids);
            }
        }
        let logs: Vec<PgRow> = found
            .rows
            .into_iter()
            .filter(|log| {
                if pg_uuid(log, "triggeredByIncidentId")
                    .is_some_and(|id| private_inc_ids.contains(&id))
                {
                    return false;
                }
                if pg_uuid(log, "triggeredByAlertId")
                    .is_some_and(|id| private_alert_ids.contains(&id))
                {
                    return false;
                }
                true
            })
            .collect();

        let log_ids: Vec<String> = logs.iter().filter_map(|l| pg_str(l, "_id")).collect();
        let mut notified_by_log: HashMap<String, Vec<String>> = HashMap::new();
        if !log_ids.is_empty() {
            let mut tq = Map::new();
            tq.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            tq.insert(
                "onCallDutyPolicyExecutionLogId".to_string(),
                json!({ "_type": "Includes", "value": &log_ids }),
            );
            let tsel = Map::from_iter([
                ("onCallDutyPolicyExecutionLogId".to_string(), json!(true)),
                ("status".to_string(), json!(true)),
                ("isAcknowledged".to_string(), json!(true)),
                ("acknowledgedAt".to_string(), json!(true)),
                ("alertSentToUser".to_string(), person),
            ]);
            if let Ok(tl) = service
                .find_by(
                    pg_table("OnCallDutyPolicyExecutionLogTimeline")?,
                    tq,
                    Some(&tsel),
                    Some(&pg_sort("createdAt", "ASC")),
                    0,
                    500,
                    &props,
                    false,
                )
                .await
            {
                for step in &tl.rows {
                    let Some(lid) = pg_str(step, "onCallDutyPolicyExecutionLogId") else {
                        continue;
                    };
                    let Some(who) = person_label(step, "alertSentToUser") else {
                        continue;
                    };
                    let st = pg_str(step, "status").unwrap_or_else(|| "Unknown".to_string());
                    let ack = if pg_bool(step, "isAcknowledged") == Some(true)
                        || pg_timestamp(step, "acknowledgedAt").is_some()
                    {
                        " (acknowledged)"
                    } else {
                        ""
                    };
                    notified_by_log
                        .entry(lid.to_lowercase())
                        .or_default()
                        .push(format!("{who}: {st}{ack}"));
                }
            }
        }

        let rows: Vec<Value> = logs
            .iter()
            .map(|log| {
                let id = pg_str(log, "_id").unwrap_or_default();
                let trigger = if let Some(title) = related_str(log, "triggeredByIncident", "title")
                {
                    format!("Incident: {title}")
                } else if let Some(title) = related_str(log, "triggeredByAlert", "title") {
                    format!("Alert: {title}")
                } else if let Some(who) = person_label(log, "triggeredByUser") {
                    format!("Manually triggered by {who}")
                } else {
                    String::new()
                };
                let notified = notified_by_log
                    .get(&id.to_lowercase())
                    .map(|entries| entries.join(", "))
                    .unwrap_or_else(|| "No individual notifications recorded".to_string());
                json!({
                    "id": id,
                    "triggeredAt": pg_timestamp(log, "createdAt"),
                    "createdAt": pg_timestamp(log, "createdAt"),
                    "policy": related_str(log, "onCallDutyPolicy", "name"),
                    "policyId": pg_str(log, "onCallDutyPolicyId"),
                    "trigger": if trigger.is_empty() { Value::Null } else { json!(trigger) },
                    "status": pg_str(log, "status"),
                    "statusMessage": pg_str(log, "statusMessage"),
                    "aiHoldOutcome": pg_str(log, "aiHoldOutcome"),
                    "escalatedToRuleOrder": pg_i64(log, "lastExecutedEscalationRuleOrder"),
                    "acknowledgedBy": person_label(log, "acknowledgedByUser"),
                    "acknowledgedAt": pg_timestamp(log, "acknowledgedAt"),
                    "notified": notified,
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_cloud_resource`: inspects one `CloudResource` by required `cloudResourceId`
    /// with full provider metadata, tags, status, endpoints, and relationships (`#16581`).
    pub(super) async fn tool_query_cloud_resource(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(resource_id) = arg_uuid(args, "cloudResourceId") else {
            return Err(
                "cloudResourceId (UUID) is required. Use query_telemetry_resources with resourceType 'CloudResource' to find IDs."
                    .to_string(),
            );
        };
        let (service, props) = self.pg_reader();
        let table = pg_table("CloudResource")?;
        let mut q = Map::new();
        q.insert("_id".to_string(), json!(resource_id.to_string()));
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        let sel = pg_select_cols(&[
            "_id",
            "name",
            "description",
            "resourceIdentifier",
            "cloudProvider",
            "cloudPlatform",
            "cloudRegion",
            "cloudAccountId",
            "cloudResourceType",
            "cloudResourceKind",
            "cloudResourceGroup",
            "providerResourceId",
            "healthSeverity",
            "otelCollectorStatus",
            "lastSeenAt",
            "inventoriedAt",
            "isArchived",
            "cloudTags",
            "cloudProperties",
            "cloudRelationships",
            "cloudEndpoints",
            "cloudReadings",
        ]);
        let found = service
            .find_by(table, q, Some(&sel), None, 0, 1, &props, false)
            .await
            .map_err(|e| format_db_error("query_cloud_resource", e))?;
        let Some(r) = found.rows.first() else {
            return Err("Cloud resource not found or you do not have access to it.".to_string());
        };
        let row = json!({
            "id": pg_str(r, "_id").unwrap_or_default(),
            "name": pg_str(r, "name"),
            "description": pg_str(r, "description"),
            "resourceIdentifier": pg_str(r, "resourceIdentifier"),
            "cloudProvider": pg_str(r, "cloudProvider"),
            "cloudPlatform": pg_str(r, "cloudPlatform"),
            "cloudRegion": pg_str(r, "cloudRegion"),
            "cloudAccountId": pg_str(r, "cloudAccountId"),
            "cloudResourceType": pg_str(r, "cloudResourceType"),
            "cloudResourceKind": pg_str(r, "cloudResourceKind"),
            "cloudResourceGroup": pg_str(r, "cloudResourceGroup"),
            "providerResourceId": pg_str(r, "providerResourceId"),
            "healthSeverity": pg_str(r, "healthSeverity"),
            "otelCollectorStatus": pg_str(r, "otelCollectorStatus"),
            "lastSeenAt": pg_timestamp(r, "lastSeenAt"),
            "inventoriedAt": pg_timestamp(r, "inventoriedAt"),
            "isArchived": pg_bool(r, "isArchived").unwrap_or(false),
            "tags": pg_plain(r, "cloudTags").cloned().unwrap_or(Value::Null),
            "metadata": pg_plain(r, "cloudProperties").cloned().unwrap_or(Value::Null),
            "relationships": pg_plain(r, "cloudRelationships").cloned().unwrap_or(Value::Null),
            "endpoints": pg_plain(r, "cloudEndpoints").cloned().unwrap_or(Value::Null),
            "readings": pg_plain(r, "cloudReadings").cloned().unwrap_or(Value::Null),
        });
        Ok(json_outcome(
            json!({ "resource": row.clone(), "rows": [row], "count": 1 }),
            1,
        ))
    }

    /// `query_cloud_accounts`: lists connected AWS/Azure/GCP `CloudAccount` rows filtered by
    /// `cloudAccountRecordId`, `provider`, and `search`, including sync/AI health (`#16581`).
    pub(super) async fn tool_query_cloud_accounts(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("CloudAccount")?;
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(id) = arg_uuid(args, "cloudAccountRecordId") {
            q.insert("_id".to_string(), json!(id.to_string()));
        }
        let sel = pg_select_cols(&[
            "_id",
            "name",
            "description",
            "provider",
            "accountId",
            "providerAccountName",
            "resourceCount",
            "regionCount",
            "lastSeenAt",
            "inventoryListedAt",
            "isAiInvestigationEnabled",
            "isAiLogReadEnabled",
            "aiRemediationMode",
            "aiAccessLastVerifiedAt",
            "aiAccessLastError",
        ]);
        let sort = pg_sort("name", "ASC");
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                skip,
                limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_cloud_accounts", e))?;

        let provider_filter = arg_str(args, "provider").map(str::to_ascii_lowercase);
        let search_filter = arg_str(args, "search").map(str::to_ascii_lowercase);

        let rows: Vec<Value> = found
            .rows
            .iter()
            .filter(|r| {
                if let Some(ref want_prov) = provider_filter {
                    let actual = pg_str(r, "provider")
                        .map(|p| p.to_ascii_lowercase())
                        .unwrap_or_default();
                    if actual != *want_prov && !actual.contains(want_prov) {
                        return false;
                    }
                }
                if let Some(ref needle) = search_filter {
                    let hit = contains_ci(pg_str(r, "name").as_deref(), needle)
                        || contains_ci(pg_str(r, "accountId").as_deref(), needle)
                        || contains_ci(pg_str(r, "providerAccountName").as_deref(), needle);
                    if !hit {
                        return false;
                    }
                }
                true
            })
            .map(|r| {
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "name": pg_str(r, "name"),
                    "description": pg_str(r, "description"),
                    "provider": pg_str(r, "provider"),
                    "accountId": pg_str(r, "accountId"),
                    "providerAccountName": pg_str(r, "providerAccountName"),
                    "resourceCount": pg_i64(r, "resourceCount"),
                    "regionCount": pg_i64(r, "regionCount"),
                    "lastSeenAt": pg_timestamp(r, "lastSeenAt"),
                    "inventoryListedAt": pg_timestamp(r, "inventoryListedAt"),
                    "isAiInvestigationEnabled": pg_bool(r, "isAiInvestigationEnabled"),
                    "isAiLogReadEnabled": pg_bool(r, "isAiLogReadEnabled"),
                    "aiRemediationMode": pg_str(r, "aiRemediationMode"),
                    "aiAccessLastVerifiedAt": pg_timestamp(r, "aiAccessLastVerifiedAt"),
                    "aiAccessLastError": pg_str(r, "aiAccessLastError"),
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_scheduled_maintenance`: filters by `scheduledMaintenanceId`, `pastDays`,
    /// `upcomingDays`, `limit`, `skip`, returning state and affected monitors (`#16581`).
    pub(super) async fn tool_query_scheduled_maintenance(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("ScheduledMaintenance")?;
        let limit = u32::try_from(arg_limit(args, 20, 100)).unwrap_or(20);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(id) = arg_uuid(args, "scheduledMaintenanceId") {
            q.insert("_id".to_string(), json!(id.to_string()));
        } else {
            let past_days = args
                .get("pastDays")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(7.0)
                .clamp(0.0, 365.0);
            let upcoming_days = args
                .get("upcomingDays")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(30.0)
                .clamp(0.0, 365.0);
            let now = Utc::now();
            let window_start = now - ChronoDuration::seconds((past_days * 86_400.0) as i64);
            let window_end = now + ChronoDuration::seconds((upcoming_days * 86_400.0) as i64);
            if args.get("pastDays").is_some() || args.get("upcomingDays").is_some() {
                q.insert(
                    "startsAt".to_string(),
                    json!({ "_type": "LessThanOrEqual", "value": window_end.to_rfc3339() }),
                );
                q.insert(
                    "endsAt".to_string(),
                    json!({ "_type": "GreaterThanOrEqual", "value": window_start.to_rfc3339() }),
                );
            }
        }
        let sel = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("title".to_string(), json!(true)),
            ("description".to_string(), json!(true)),
            ("startsAt".to_string(), json!(true)),
            ("endsAt".to_string(), json!(true)),
            ("scheduledMaintenanceNumber".to_string(), json!(true)),
            ("isVisibleOnStatusPage".to_string(), json!(true)),
            (
                "currentScheduledMaintenanceState".to_string(),
                json!({ "name": true }),
            ),
            ("monitors".to_string(), json!({ "name": true })),
            ("statusPages".to_string(), json!({ "name": true })),
        ]);
        let sort = pg_sort("startsAt", "DESC");
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                skip,
                limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_scheduled_maintenance", e))?;

        let rows: Vec<Value> = found
            .rows
            .iter()
            .map(|r| {
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "title": pg_str(r, "title"),
                    "description": pg_str(r, "description"),
                    "state": related_str(r, "currentScheduledMaintenanceState", "name"),
                    "startsAt": pg_timestamp(r, "startsAt"),
                    "endsAt": pg_timestamp(r, "endsAt"),
                    "monitors": related_names(r, "monitors"),
                    "statusPages": related_names(r, "statusPages"),
                    "isVisibleOnStatusPage": pg_bool(r, "isVisibleOnStatusPage"),
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_status_pages`: filters by `statusPageId`, excludes archived on list, supports
    /// `limit`/`skip`, and enriches with resource and subscriber counts (`#16581`).
    pub(super) async fn tool_query_status_pages(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("StatusPage")?;
        let limit = u32::try_from(arg_limit(args, 20, 100)).unwrap_or(20);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(id) = arg_uuid(args, "statusPageId") {
            q.insert("_id".to_string(), json!(id.to_string()));
        } else {
            q.insert(
                "isArchived".to_string(),
                json!({ "_type": "EqualToOrNull", "value": false }),
            );
        }
        let sel = pg_select_cols(&[
            "_id",
            "name",
            "slug",
            "pageTitle",
            "pageDescription",
            "description",
            "isPublicStatusPage",
            "isArchived",
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                skip,
                limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_status_pages", e))?;

        let mut rows = Vec::with_capacity(found.rows.len());
        for r in &found.rows {
            let sp_id = pg_str(r, "_id").unwrap_or_default();
            let mut rq = Map::new();
            rq.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            rq.insert("statusPageId".to_string(), json!(sp_id));
            let resource_count = service
                .count_by(
                    pg_table("StatusPageResource")?,
                    rq.clone(),
                    None,
                    &props,
                    false,
                )
                .await
                .map(|c| c.count)
                .unwrap_or(0);
            let subscriber_count = service
                .count_by(pg_table("StatusPageSubscriber")?, rq, None, &props, false)
                .await
                .map(|c| c.count)
                .unwrap_or(0);
            rows.push(json!({
                "id": sp_id,
                "name": pg_str(r, "name"),
                "slug": pg_str(r, "slug"),
                "pageTitle": pg_str(r, "pageTitle"),
                "description": pg_str(r, "description").or_else(|| pg_str(r, "pageDescription")),
                "visibility": if pg_bool(r, "isPublicStatusPage") == Some(false) { "Private" } else { "Public" },
                "isArchived": pg_bool(r, "isArchived").unwrap_or(false),
                "resourceCount": resource_count,
                "subscriberCount": subscriber_count,
            }));
        }
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_status_page_announcements`: filters by `statusPageId`, `withinDays`, `limit`,
    /// `skip`, returning announcement dates and linked status page names (`#16581`).
    pub(super) async fn tool_query_status_page_announcements(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("StatusPageAnnouncement")?;
        let limit = u32::try_from(arg_limit(args, 15, 50)).unwrap_or(15);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(sp_id) = arg_uuid(args, "statusPageId") {
            q.insert("statusPages".to_string(), json!(sp_id.to_string()));
        }
        if let Some(days) = args
            .get("withinDays")
            .and_then(Value::as_f64)
            .filter(|d| d.is_finite() && *d > 0.0)
        {
            let clamped = days.clamp(1.0, 365.0);
            let now = Utc::now();
            let start = now - ChronoDuration::seconds((clamped * 86_400.0) as i64);
            q.insert(
                "showAnnouncementAt".to_string(),
                json!({ "_type": "InBetween", "startValue": start.to_rfc3339(), "endValue": now.to_rfc3339() }),
            );
        }
        let sel = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("title".to_string(), json!(true)),
            ("description".to_string(), json!(true)),
            ("showAnnouncementAt".to_string(), json!(true)),
            ("endAnnouncementAt".to_string(), json!(true)),
            (
                "statusPages".to_string(),
                json!({ "_id": true, "name": true }),
            ),
        ]);
        let sort = pg_sort("showAnnouncementAt", "DESC");
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                skip,
                limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_status_page_announcements", e))?;

        let rows: Vec<Value> = found
            .rows
            .iter()
            .map(|r| {
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "title": pg_str(r, "title"),
                    "description": pg_str(r, "description"),
                    "showAnnouncementAt": pg_timestamp(r, "showAnnouncementAt"),
                    "endAnnouncementAt": pg_timestamp(r, "endAnnouncementAt"),
                    "statusPages": related_names(r, "statusPages"),
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_runbooks`: filters by `runbookId`, `limit`, `skip`, returning step counts and, for
    /// a single runbook, its ordered steps and recent executions (`#16581`).
    pub(super) async fn tool_query_runbooks(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("Runbook")?;
        let limit = u32::try_from(arg_limit(args, 15, 50)).unwrap_or(15);
        let skip = arg_skip(args);

        let single_id = arg_uuid(args, "runbookId");
        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(id) = single_id {
            q.insert("_id".to_string(), json!(id.to_string()));
        }
        let sel = pg_select_cols(&[
            "_id",
            "name",
            "description",
            "isEnabled",
            "steps",
            "createdAt",
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                skip,
                limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_runbooks", e))?;

        let mut rows = Vec::with_capacity(found.rows.len());
        for r in &found.rows {
            let id = pg_str(r, "_id").unwrap_or_default();
            let steps_arr = pg_plain(r, "steps")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut obj = Map::from_iter([
                ("id".to_string(), json!(id)),
                ("name".to_string(), json!(pg_str(r, "name"))),
                ("description".to_string(), json!(pg_str(r, "description"))),
                (
                    "isEnabled".to_string(),
                    json!(pg_bool(r, "isEnabled").unwrap_or(true)),
                ),
                ("stepCount".to_string(), json!(steps_arr.len())),
                ("createdAt".to_string(), json!(pg_timestamp(r, "createdAt"))),
            ]);
            if single_id.is_some() {
                obj.insert("steps".to_string(), Value::Array(steps_arr));
                let mut eq = Map::new();
                eq.insert(
                    "projectId".to_string(),
                    json!(self.caller.project_id.to_string()),
                );
                eq.insert("runbookId".to_string(), json!(id));
                let esel = pg_select_cols(&[
                    "_id",
                    "status",
                    "startedAt",
                    "completedAt",
                    "failureReason",
                    "createdAt",
                ]);
                let runs: Vec<Value> = service
                    .find_by(
                        pg_table("RunbookExecution")?,
                        eq,
                        Some(&esel),
                        Some(&pg_sort("createdAt", "DESC")),
                        0,
                        5,
                        &props,
                        false,
                    )
                    .await
                    .map(|f| {
                        f.rows
                            .iter()
                            .map(|ex| {
                                json!({
                                    "id": pg_str(ex, "_id").unwrap_or_default(),
                                    "status": pg_str(ex, "status"),
                                    "startedAt": pg_timestamp(ex, "startedAt"),
                                    "completedAt": pg_timestamp(ex, "completedAt"),
                                    "failureReason": pg_str(ex, "failureReason"),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                obj.insert("recentRuns".to_string(), Value::Array(runs));
            }
            rows.push(Value::Object(obj));
        }
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_workflows`: filters by `workflowId`, `limit`, `skip`, `runsLimit`, `includeSteps`,
    /// enriching with recent `WorkflowLog` runs and optional graph step summaries (`#16581`).
    pub(super) async fn tool_query_workflows(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("Workflow")?;
        let limit = u32::try_from(arg_limit(args, 15, 50)).unwrap_or(15);
        let skip = arg_skip(args);
        let runs_limit = u32::try_from(
            args.get("runsLimit")
                .and_then(Value::as_i64)
                .unwrap_or(5)
                .clamp(0, 20),
        )
        .unwrap_or(5);
        let include_steps = args
            .get("includeSteps")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let single_id = arg_uuid(args, "workflowId");

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(id) = single_id {
            q.insert("_id".to_string(), json!(id.to_string()));
        } else {
            q.insert(
                "isArchived".to_string(),
                json!({ "_type": "EqualToOrNull", "value": false }),
            );
        }
        let sel = pg_select_cols(&[
            "_id",
            "name",
            "description",
            "isEnabled",
            "isArchived",
            "graph",
            "createdAt",
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                skip,
                limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_workflows", e))?;

        let mut rows = Vec::with_capacity(found.rows.len());
        for r in &found.rows {
            let id = pg_str(r, "_id").unwrap_or_default();
            let mut obj = Map::from_iter([
                ("id".to_string(), json!(id)),
                ("name".to_string(), json!(pg_str(r, "name"))),
                ("description".to_string(), json!(pg_str(r, "description"))),
                (
                    "isEnabled".to_string(),
                    json!(pg_bool(r, "isEnabled").unwrap_or(false)),
                ),
                ("createdAt".to_string(), json!(pg_timestamp(r, "createdAt"))),
            ]);
            if include_steps || single_id.is_some() {
                let nodes: Vec<Value> = pg_plain(r, "graph")
                    .and_then(|g| g.get("nodes"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .map(|node| {
                                json!({
                                    "id": node.get("id"),
                                    "componentId": node.pointer("/data/metadataId").or_else(|| node.get("type")),
                                    "title": node.pointer("/data/title"),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                obj.insert("stepCount".to_string(), json!(nodes.len()));
                obj.insert("steps".to_string(), Value::Array(nodes));
            }
            if runs_limit > 0 && single_id.is_some() {
                let mut lq = Map::new();
                lq.insert(
                    "projectId".to_string(),
                    json!(self.caller.project_id.to_string()),
                );
                lq.insert("workflowId".to_string(), json!(id));
                let lsel = pg_select_cols(&[
                    "_id",
                    "workflowStatus",
                    "startedAt",
                    "completedAt",
                    "createdAt",
                ]);
                let runs: Vec<Value> = service
                    .find_by(
                        pg_table("WorkflowLog")?,
                        lq,
                        Some(&lsel),
                        Some(&pg_sort("createdAt", "DESC")),
                        0,
                        runs_limit,
                        &props,
                        false,
                    )
                    .await
                    .map(|f| {
                        f.rows
                            .iter()
                            .map(|lg| {
                                json!({
                                    "id": pg_str(lg, "_id").unwrap_or_default(),
                                    "status": pg_str(lg, "workflowStatus"),
                                    "startedAt": pg_timestamp(lg, "startedAt"),
                                    "completedAt": pg_timestamp(lg, "completedAt"),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                obj.insert("recentRuns".to_string(), Value::Array(runs));
            }
            rows.push(Value::Object(obj));
        }
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }

    /// `query_teams`: filters by `teamId`, `limit`, `skip`, enriching every team with its
    /// accepted `TeamMember` users (`#16581`).
    pub(super) async fn tool_query_teams(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let table = pg_table("Team")?;
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let skip = arg_skip(args);

        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(id) = arg_uuid(args, "teamId") {
            q.insert("_id".to_string(), json!(id.to_string()));
        }
        let sel = pg_select_cols(&["_id", "name", "description"]);
        let sort = pg_sort("name", "ASC");
        let found = service
            .find_by(
                table,
                q,
                Some(&sel),
                Some(&sort),
                skip,
                limit,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_teams", e))?;

        let team_ids: Vec<String> = found.rows.iter().filter_map(|t| pg_str(t, "_id")).collect();
        let mut members_by_team: HashMap<String, Vec<Value>> = HashMap::new();
        if !team_ids.is_empty() {
            let mut mq = Map::new();
            mq.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            mq.insert(
                "teamId".to_string(),
                json!({ "_type": "Includes", "value": &team_ids }),
            );
            mq.insert("hasAcceptedInvitation".to_string(), json!(true));
            let msel = Map::from_iter([
                ("teamId".to_string(), json!(true)),
                ("userId".to_string(), json!(true)),
                (
                    "user".to_string(),
                    json!({ "_id": true, "name": true, "email": true }),
                ),
            ]);
            match service
                .find_by(
                    pg_table("TeamMember")?,
                    mq,
                    Some(&msel),
                    None,
                    0,
                    500,
                    &props,
                    false,
                )
                .await
            {
                Ok(members) => {
                    let mut seen: HashSet<(String, String)> = HashSet::new();
                    for m in &members.rows {
                        let Some(tid) = pg_str(m, "teamId") else {
                            continue;
                        };
                        let uid = pg_str(m, "userId")
                            .or_else(|| related_str(m, "user", "_id"))
                            .unwrap_or_default();
                        if !seen.insert((tid.to_lowercase(), uid.to_lowercase())) {
                            continue;
                        }
                        members_by_team
                            .entry(tid.to_lowercase())
                            .or_default()
                            .push(json!({
                                "userId": uid,
                                "name": related_str(m, "user", "name"),
                                "email": related_str(m, "user", "email"),
                            }));
                    }
                }
                Err(err) if is_rbac_refusal(&err) => {}
                Err(err) => return Err(format_db_error("query_teams members", err)),
            }
        }

        let rows: Vec<Value> = found
            .rows
            .iter()
            .map(|t| {
                let id = pg_str(t, "_id").unwrap_or_default();
                let members = members_by_team
                    .remove(&id.to_lowercase())
                    .unwrap_or_default();
                let member_count = members.len();
                json!({
                    "id": id,
                    "name": pg_str(t, "name"),
                    "description": pg_str(t, "description"),
                    "memberCount": member_count,
                    "members": members,
                })
            })
            .collect();
        let n = rows.len();
        Ok(json_outcome(json!({ "rows": rows, "count": n }), n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_of(val: Value) -> PgRow {
        val.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn escalation_chain_and_person_helpers_cover_empty_fallback_and_next_in_rotation() {
        let empty = PolicyEscalationData::default();
        assert_eq!(empty.format_chain("p1"), "No escalation rules configured");

        let esc = PolicyEscalationData {
            rules: vec![
                row_of(json!({
                    "_id": "r1",
                    "onCallDutyPolicyId": "p1",
                    "name": "Primary",
                    "order": 1,
                    "escalateAfterInMinutes": 10
                })),
                row_of(json!({
                    "_id": "r2",
                    "onCallDutyPolicyId": "p1",
                    "name": "Empty Rule",
                    "order": 2
                })),
            ],
            users: vec![row_of(json!({
                "onCallDutyPolicyEscalationRuleId": "r1",
                "user": { "_id": "u1", "email": { "_type": "Email", "value": "bob@acme.io" } }
            }))],
            teams: vec![row_of(json!({
                "onCallDutyPolicyEscalationRuleId": "r1",
                "team": { "_id": "t1", "name": "SRE" }
            }))],
            schedules: vec![row_of(json!({
                "onCallDutyPolicyEscalationRuleId": "r1",
                "pageNextInRotation": true,
                "onCallDutyPolicySchedule": { "_id": "s1", "name": "Weekly" }
            }))],
        };
        let chain = esc.format_chain("p1");
        assert!(chain.contains("bob@acme.io"), "{chain}");
        assert!(chain.contains("SRE"), "{chain}");
        assert!(chain.contains("Weekly (next in rotation)"), "{chain}");
        assert!(chain.contains("no targets"), "{chain}");

        let empty_sched = row_of(json!({ "_id": "s2", "name": "Unassigned" }));
        let formatted = format_schedule_status_row(&empty_sched, "Schedule".to_string(), None);
        assert_eq!(formatted["onCallNow"], json!(NO_ONE_ON_CALL));

        let with_rel = row_of(json!({
            "monitors": [{ "name": "API" }, { "name": "   " }],
            "user": { "_id": "u-only" }
        }));
        assert_eq!(related_names(&with_rel, "monitors"), vec!["API"]);
        assert_eq!(person_label(&with_rel, "user").as_deref(), Some("u-only"));
        assert!(contains_ci(Some("AWS"), "aws"));
        assert!(!contains_ci(None, "aws"));
    }
}
