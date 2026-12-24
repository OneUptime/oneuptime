//! Node/MCP-parity operational PostgreSQL read tools on [`PgClickHouseToolExecutor`] (`#16581`):
//! `query_on_call_policies`, `get_on_call_status`, `query_runbooks` and `query_workflows`.
//!
//! Every tool runs through [`PgClickHouseToolExecutor::pg_reader`], so both viewer-scoped
//! Ask AI / Investigation Evidence calls and project-scoped autonomous investigation runs
//! execute the exact same full-fidelity queries, filters, pagination, and relations.

use std::collections::HashMap;

use ou_db_pg::{InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::action_tools::{format_db_error, pg_table};
use super::pg_viewer_reads::{
    pg_bool, pg_i64, pg_plain, pg_select_cols, pg_sort, pg_str, pg_timestamp,
};
use super::*;
use crate::agentic::ToolExecutionOutcome;
use crate::workflow_reads::{query_workflows, WorkflowReader, QUERY_WORKFLOWS};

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

    /// `query_workflows` ([`crate::workflow_reads`]).
    pub(super) async fn tool_query_workflows(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let reader = WorkflowReader {
            project_id: self.caller.project_id,
            service: &service,
            props: &props,
        };
        let args = args.as_object().cloned().unwrap_or_default();
        let read = query_workflows(&reader, &args)
            .await
            .map_err(|e| format_db_error(QUERY_WORKFLOWS, e))?;
        Ok(ToolExecutionOutcome {
            success: true,
            text: read.text,
            row_count: Some(read.row_count),
            error_message: None,
            details: None,
        })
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
    }
}
