//! Node/MCP-parity change-correlation tools on [`PgClickHouseToolExecutor`] (`#16581`):
//! - `recent_changes`: `serviceId`/`cloudResourceId`/`cloudAccountId`/`limitPerSource`,
//!   split cloud vs non-cloud `ChangeEventV1` queries, resolved `serviceName`s, newly-seen
//!   `TelemetryException`s, `MonitorStatusTimeline` transitions, and overlapping
//!   `ScheduledMaintenance` windows.
//! - `get_change_details`: structured change facts + connected GitHub/GitLab/Forgejo/Gitea
//!   shipped commits, pull/merge requests, authors, and touched files via [`crate::change_code`].

use std::collections::{HashMap, HashSet};

use chrono::DateTime;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::action_tools::pg_table;
use super::pg_viewer_reads::{is_rbac_refusal, pg_select_cols, pg_sort, pg_str, pg_timestamp};
use super::*;
use crate::agentic::ToolExecutionOutcome;
use crate::change_code::{
    is_previous_deploy_of, ChangeCode, ChangeCodeFields, ChangeCodeLookup, CodeRepositoryType,
    OpenedChangeRepository,
};

const CLOUD_PROVIDER_KEY: &str = "cloud.provider";
const CLOUD_ACCOUNT_ID_KEY: &str = "cloud.account.id";
const RESOURCE_ID_KEY: &str = "oneuptime.resource.id";
const PREVIOUS_CHANGES_SEARCHED: usize = 20;

fn attr_first(attrs: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| match attrs.get(*k)? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn short_commit_sha(sha: &str) -> &str {
    let s = sha.trim();
    if (12..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        &s[..7]
    } else {
        s
    }
}

fn describe_change_source(source: &str) -> &str {
    match source {
        "api" => "the change-events API",
        "service-version" => "a new service.version in telemetry",
        "kubernetes" => "a new Kubernetes ReplicaSet",
        "app-platform" => "a new revision on an app platform",
        "oneuptime-ai" => "a fix OneUptime AI ran",
        "runbook" => "a runbook OneUptime ran",
        "cloud" => "the cloud account's activity log",
        "cloud-health" => "the cloud provider's health events",
        "openstack" => "the OpenStack cloud's own notifications",
        "github" => "a GitHub webhook",
        other => other,
    }
}

fn extract_change_code_fields(attrs: &Map<String, Value>) -> ChangeCodeFields {
    ChangeCodeFields {
        commit_sha: attr_first(
            attrs,
            &[
                "vcs.ref.head.revision",
                "vcs.repository.ref.revision",
                "git.commit.sha",
                "git.sha",
                "commit.sha",
                "commit_sha",
                "commitSha",
                "commit",
                "sha",
            ],
        ),
        repository_url: attr_first(
            attrs,
            &[
                "vcs.repository.url.full",
                "repository.url",
                "repository_url",
                "repositoryUrl",
                "repository",
                "repo",
            ],
        ),
        environment: attr_first(
            attrs,
            &[
                "deployment.environment.name",
                "deployment.environment",
                "environment",
                "env",
            ],
        ),
    }
}

fn format_change_code_json(code: &ChangeCode) -> Value {
    let repo = format!("{}/{}", code.repository.owner, code.repository.name);
    let is_gitlab = code.repository.provider == CodeRepositoryType::GitLab;
    let map_commit = |c: &crate::change_code::CodeHostCommitSummary| {
        let author = c
            .author_login
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| c.author_name.clone());
        json!({
            "sha": short_commit_sha(&c.sha),
            "fullSha": c.sha,
            "author": author,
            "message": c.message,
            "pullRequestNumbers": c.pull_request_numbers,
        })
    };
    let map_file = |f: &crate::change_code::CodeHostCommitFile| {
        json!({
            "path": f.path,
            "status": f.status,
            "additions": f.additions,
            "deletions": f.deletions,
        })
    };

    if let Some(range) = &code.range {
        return json!({
            "repository": repo,
            "provider": if is_gitlab { "GitLab" } else { "Git" },
            "baseCommitSha": code.base_commit_sha.as_deref().map(short_commit_sha),
            "status": range.status,
            "totalCommits": range.total_commits,
            "isTruncated": range.is_truncated,
            "commits": range.commits.iter().map(map_commit).collect::<Vec<_>>(),
            "files": range.files.iter().map(map_file).collect::<Vec<_>>(),
        });
    }

    let commits: Vec<Value> = code.commit.iter().map(map_commit).collect();
    let prs: Vec<Value> = code
        .pull_requests
        .iter()
        .map(|pr| {
            json!({
                "number": pr.number,
                "title": pr.title,
                "author": pr.author_login,
                "mergedAt": pr.merged_at,
                "url": pr.url,
            })
        })
        .collect();
    let files: Vec<Value> = code.files.iter().map(map_file).collect();
    json!({
        "repository": repo,
        "provider": if is_gitlab { "GitLab" } else { "Git" },
        "uncomparedBaseCommitSha": code.uncompared_base_commit_sha.as_deref().map(short_commit_sha),
        "totalCommits": commits.len(),
        "commits": commits,
        "pullRequests": prs,
        "files": files,
    })
}

fn enrich_change_row(row: &mut Value, service_names: &HashMap<String, String>) {
    let Some(obj) = row.as_object_mut() else {
        return;
    };
    if let Some(sid) = obj
        .get("serviceId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if let Some(name) = service_names.get(&sid.to_lowercase()) {
            obj.insert("serviceName".to_string(), json!(name));
        }
    }
    if let Some(attrs) = obj.get("attributes").and_then(Value::as_object).cloned() {
        let fields = extract_change_code_fields(&attrs);
        if let Some(ver) = attr_first(
            &attrs,
            &["service.version", "version", "release", "app.version"],
        ) {
            obj.insert("version".to_string(), json!(ver));
        }
        if let Some(prev) = attr_first(
            &attrs,
            &[
                "oneuptime.change.previous_version",
                "previous_version",
                "previousVersion",
            ],
        ) {
            obj.insert("previousVersion".to_string(), json!(prev));
        }
        if let Some(sha) = fields.commit_sha {
            obj.insert("commit".to_string(), json!(short_commit_sha(&sha)));
        }
        if let Some(branch) = attr_first(
            &attrs,
            &["vcs.ref.head.name", "vcs.repository.ref.name", "branch"],
        ) {
            obj.insert("branch".to_string(), json!(branch));
        }
        if let Some(pr) = attr_first(
            &attrs,
            &[
                "vcs.change.id",
                "vcs.repository.change.id",
                "pull_request",
                "pullRequest",
                "pr",
            ],
        ) {
            obj.insert("pullRequest".to_string(), json!(pr));
        }
        if let Some(env) = fields.environment {
            obj.insert("environment".to_string(), json!(env));
        }
        if let Some(repo) = fields.repository_url {
            obj.insert("repository".to_string(), json!(repo));
        }
        if let Some(src) = attr_first(&attrs, &["oneuptime.change.source"]) {
            obj.insert(
                "recordedFrom".to_string(),
                json!(describe_change_source(&src)),
            );
        }
    }
}

impl PgClickHouseToolExecutor {
    async fn resolve_service_names(&self, ids: &[String]) -> HashMap<String, String> {
        let mut out = HashMap::new();
        let valid_uuids: Vec<String> = ids
            .iter()
            .filter_map(|raw| Uuid::parse_str(raw.trim()).ok().map(|u| u.to_string()))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if valid_uuids.is_empty() {
            return out;
        }
        let (service, props) = self.pg_reader();
        let Ok(table) = pg_table("Service") else {
            return out;
        };
        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        q.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": &valid_uuids }),
        );
        let sel = pg_select_cols(&["_id", "name"]);
        if let Ok(found) = service
            .find_by(
                table,
                q,
                Some(&sel),
                None,
                0,
                u32::try_from(valid_uuids.len()).unwrap_or(100),
                &props,
                false,
            )
            .await
        {
            for r in &found.rows {
                if let (Some(id), Some(name)) = (pg_str(r, "_id"), pg_str(r, "name")) {
                    out.insert(id.to_lowercase(), name);
                }
            }
        }
        out
    }

    /// `recent_changes`: Node/MCP parity across all 4 sources (`ChangeEventV1`, newly-seen
    /// `TelemetryException`s, `MonitorStatusTimeline`, overlapping `ScheduledMaintenance`),
    /// honoring `serviceId`, `cloudResourceId`, `cloudAccountId`, and `limitPerSource` (`#16581`).
    pub(super) async fn tool_recent_changes_full(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let per_source = args
            .get("limitPerSource")
            .or_else(|| args.get("limit"))
            .and_then(Value::as_i64)
            .unwrap_or(15)
            .clamp(1, 50);
        let (start, end) = ch_time_window(args, 24 * 60);
        let service_id = arg_uuid(args, "serviceId");
        let cloud_resource_id = arg_str(args, "cloudResourceId");
        let cloud_account_id = arg_str(args, "cloudAccountId");
        let scoped_cloud_only = cloud_resource_id.is_some() || cloud_account_id.is_some();

        // 1. ClickHouse ChangeEventV1
        let mut ch_changes: Vec<Value> = Vec::new();
        if self.clickhouse.is_some() {
            let base_conds = vec![
                format!("time >= parseDateTime64BestEffort('{start}')"),
                format!("time <= parseDateTime64BestEffort('{end}')"),
            ];
            let select_cols = "_id AS changeId, time, primaryEntityId AS serviceId, \
                               title, description AS summary, eventType AS changeType, attributes";
            if service_id.is_some() || scoped_cloud_only {
                let mut conds = base_conds;
                if let Some(sid) = service_id {
                    conds.push(format!("primaryEntityId = '{sid}'"));
                }
                if let Some(rid) = cloud_resource_id {
                    conds.push(format!(
                        "attributes['{RESOURCE_ID_KEY}'] = '{}'",
                        ch_escape(rid)
                    ));
                }
                if let Some(acct) = cloud_account_id {
                    conds.push(format!(
                        "attributes['{CLOUD_ACCOUNT_ID_KEY}'] = '{}'",
                        ch_escape(acct)
                    ));
                }
                let q = ChSelectQuery::new(
                    select_cols,
                    "ChangeEventV1",
                    conds,
                    format!("ORDER BY time DESC LIMIT {per_source}"),
                );
                ch_changes = self.run_ch_select(&q).await?;
            } else {
                // Split non-cloud vs cloud changes so busy cloud activity doesn't crowd out deploys.
                let mut non_cloud_conds = base_conds.clone();
                non_cloud_conds.push(format!("NOT has(attributeKeys, '{CLOUD_PROVIDER_KEY}')"));
                let mut cloud_conds = base_conds;
                cloud_conds.push(format!("has(attributeKeys, '{CLOUD_PROVIDER_KEY}')"));

                let non_cloud = self
                    .run_ch_select(&ChSelectQuery::new(
                        select_cols,
                        "ChangeEventV1",
                        non_cloud_conds,
                        format!("ORDER BY time DESC LIMIT {per_source}"),
                    ))
                    .await?;
                let cloud = self
                    .run_ch_select(&ChSelectQuery::new(
                        select_cols,
                        "ChangeEventV1",
                        cloud_conds,
                        format!("ORDER BY time DESC LIMIT {per_source}"),
                    ))
                    .await?;
                ch_changes.extend(non_cloud);
                ch_changes.extend(cloud);
                ch_changes.sort_by(|a, b| {
                    let ta = a.get("time").and_then(Value::as_str).unwrap_or("");
                    let tb = b.get("time").and_then(Value::as_str).unwrap_or("");
                    tb.cmp(ta)
                });
            }
        }

        let service_ids: Vec<String> = ch_changes
            .iter()
            .filter_map(|r| {
                r.get("serviceId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect();
        let service_names = self.resolve_service_names(&service_ids).await;
        for row in &mut ch_changes {
            enrich_change_row(row, &service_names);
        }

        let (service, props) = self.pg_reader();

        // 2. Monitor status transitions in window
        let transitions: Vec<Value> = if scoped_cloud_only || service_id.is_some() {
            Vec::new()
        } else if let Some((v_service, v_props)) = &self.viewer_resource_access {
            self.viewer_recent_monitor_transitions(v_service, v_props, per_source)
                .await?
        } else {
            let mut tq = Map::new();
            tq.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            tq.insert(
                "startsAt".to_string(),
                json!({ "_type": "InBetween", "startValue": &start, "endValue": &end }),
            );
            let tsel = Map::from_iter([
                ("monitorId".to_string(), json!(true)),
                ("startsAt".to_string(), json!(true)),
                ("monitor".to_string(), json!({ "name": true })),
                ("monitorStatus".to_string(), json!({ "name": true })),
            ]);
            match service
                .find_by(
                    pg_table("MonitorStatusTimeline")?,
                    tq,
                    Some(&tsel),
                    Some(&pg_sort("startsAt", "DESC")),
                    0,
                    u32::try_from(per_source).unwrap_or(15),
                    &props,
                    false,
                )
                .await
            {
                Ok(found) => found
                    .rows
                    .iter()
                    .map(|r| {
                        json!({
                            "monitorId": pg_str(r, "monitorId").unwrap_or_default(),
                            "monitor": r.get("monitor").and_then(|m| m.get("name")).and_then(Value::as_str),
                            "status": r.get("monitorStatus").and_then(|m| m.get("name")).and_then(Value::as_str),
                            "startsAt": pg_timestamp(r, "startsAt"),
                        })
                    })
                    .collect(),
                Err(err) if is_rbac_refusal(&err) => Vec::new(),
                Err(err) => return Err(format!("recent_changes monitor transitions failed: {err}")),
            }
        };

        // 3. Newly-seen TelemetryExceptions in window
        let new_exceptions: Vec<Value> = if scoped_cloud_only {
            Vec::new()
        } else {
            let mut eq = Map::new();
            eq.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            eq.insert(
                "firstSeenAt".to_string(),
                json!({ "_type": "InBetween", "startValue": &start, "endValue": &end }),
            );
            if let Some(sid) = service_id {
                eq.insert("primaryEntityId".to_string(), json!(sid.to_string()));
            }
            let esel = pg_select_cols(&[
                "_id",
                "primaryEntityId",
                "exceptionType",
                "message",
                "firstSeenAt",
                "occuranceCount",
            ]);
            match service
                .find_by(
                    pg_table("TelemetryException")?,
                    eq,
                    Some(&esel),
                    Some(&pg_sort("firstSeenAt", "DESC")),
                    0,
                    u32::try_from(per_source).unwrap_or(15),
                    &props,
                    false,
                )
                .await
            {
                Ok(found) => {
                    let ex_sids: Vec<String> = found
                        .rows
                        .iter()
                        .filter_map(|r| pg_str(r, "primaryEntityId"))
                        .collect();
                    let ex_snames = self.resolve_service_names(&ex_sids).await;
                    found
                        .rows
                        .iter()
                        .map(|r| {
                            let sid = pg_str(r, "primaryEntityId").unwrap_or_default();
                            json!({
                                "id": pg_str(r, "_id").unwrap_or_default(),
                                "serviceId": sid,
                                "serviceName": ex_snames.get(&sid.to_lowercase()),
                                "exceptionType": pg_str(r, "exceptionType"),
                                "message": pg_str(r, "message"),
                                "firstSeenAt": pg_timestamp(r, "firstSeenAt"),
                            })
                        })
                        .collect()
                }
                Err(err) if is_rbac_refusal(&err) => Vec::new(),
                Err(_) => Vec::new(),
            }
        };

        // 4. Overlapping ScheduledMaintenance windows (`startsAt <= end AND endsAt >= start`)
        let maintenance: Vec<Value> = if scoped_cloud_only || service_id.is_some() {
            Vec::new()
        } else {
            let mut mq = Map::new();
            mq.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            mq.insert(
                "startsAt".to_string(),
                json!({ "_type": "LessThanOrEqual", "value": &end }),
            );
            mq.insert(
                "endsAt".to_string(),
                json!({ "_type": "GreaterThanOrEqual", "value": &start }),
            );
            let msel = pg_select_cols(&["_id", "title", "startsAt", "endsAt"]);
            match service
                .find_by(
                    pg_table("ScheduledMaintenance")?,
                    mq,
                    Some(&msel),
                    Some(&pg_sort("startsAt", "DESC")),
                    0,
                    u32::try_from(per_source).unwrap_or(15),
                    &props,
                    false,
                )
                .await
            {
                Ok(found) => found
                    .rows
                    .iter()
                    .map(|r| {
                        json!({
                            "id": pg_str(r, "_id").unwrap_or_default(),
                            "title": pg_str(r, "title"),
                            "startsAt": pg_timestamp(r, "startsAt"),
                            "endsAt": pg_timestamp(r, "endsAt"),
                        })
                    })
                    .collect(),
                Err(err) if is_rbac_refusal(&err) => Vec::new(),
                Err(_) => Vec::new(),
            }
        };

        let total = ch_changes.len() + transitions.len() + new_exceptions.len() + maintenance.len();
        Ok(json_outcome(
            json!({
                "changeEvents": ch_changes,
                "monitorTransitions": transitions,
                "newExceptions": new_exceptions,
                "scheduledMaintenance": maintenance,
                "count": total,
            }),
            total,
        ))
    }

    /// `get_change_details`: fetches one `ChangeEventV1` row with resolved service name and
    /// structured attributes, and when a commit SHA is present + `code_commits` is wired,
    /// resolves the connected repository - one the run's AI rules allow - and fetches shipped
    /// commits since the previous deploy, PRs/MRs, authors, and touched files (`#16581`).
    pub(super) async fn tool_ch_get_change_details_full(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(change_id) = arg_str(args, "changeId").or_else(|| arg_str(args, "id")) else {
            return Err("changeId is required.".to_string());
        };
        let query = ChSelectQuery::new(
            "_id AS changeId, time, primaryEntityId AS serviceId, primaryEntityType, \
             eventType AS changeType, title, description AS summary, attributes",
            "ChangeEventV1",
            vec![format!("_id = '{}'", ch_escape(change_id))],
            "LIMIT 1",
        );
        let rows = self.run_ch_select(&query).await?;
        let Some(mut change) = rows.into_iter().next() else {
            return Ok(json_outcome(json!({ "change": null, "count": 0 }), 0));
        };

        let service_id = change
            .get("serviceId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let service_names = match &service_id {
            Some(sid) => self.resolve_service_names(std::slice::from_ref(sid)).await,
            None => HashMap::new(),
        };
        let service_name = service_id
            .as_deref()
            .and_then(|sid| service_names.get(&sid.to_lowercase()))
            .cloned();
        enrich_change_row(&mut change, &service_names);

        let attrs = change
            .get("attributes")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let fields = extract_change_code_fields(&attrs);

        let mut code_payload: Option<Value> = None;
        let mut code_note: Option<String> = None;

        if let Some(ref head_sha) = fields.commit_sha {
            let commits_reader = self
                .code_commits
                .clone()
                .or_else(crate::change_code::installed_code_host_commits);
            if let Some(commits_reader) = commits_reader {
                let commits_reader = commits_reader.held_to(self.code_repositories.clone());
                let (_pg_service, props) = self.pg_reader();
                let lookup = ChangeCodeLookup {
                    db: commits_reader.db().as_ref(),
                    commits: &commits_reader,
                    project_id: self.caller.project_id,
                    props: &props,
                };
                match lookup.open(&fields, service_name.as_deref()).await {
                    Ok(OpenedChangeRepository::Note(note)) => {
                        code_note = Some(note);
                    }
                    Ok(OpenedChangeRepository::Opened(reader)) => {
                        let base = self
                            .find_previous_deploy_commit(
                                service_id.as_deref(),
                                change.get("time").and_then(Value::as_str),
                                &fields,
                            )
                            .await;
                        match reader.read(base.as_deref(), head_sha).await {
                            Ok(code) => {
                                code_payload = Some(format_change_code_json(&code));
                            }
                            Err(note) => {
                                code_note = Some(note);
                            }
                        }
                    }
                    Err(error) => {
                        tracing::debug!(%error, "get_change_details: repository lookup failed");
                        code_note =
                            Some("The commits this change shipped could not be read.".to_string());
                    }
                }
            }
        }

        let mut payload = json!({
            "change": change,
            "count": 1,
        });
        if let Some(code) = code_payload {
            payload["code"] = code;
        }
        if let Some(note) = code_note {
            payload["codeNote"] = json!(note);
        }
        Ok(json_outcome(payload, 1))
    }

    async fn find_previous_deploy_commit(
        &self,
        service_id: Option<&str>,
        before_time: Option<&str>,
        current: &ChangeCodeFields,
    ) -> Option<String> {
        let sid = service_id?;
        let before = before_time?.trim();
        if before.is_empty() {
            return None;
        }
        // Normalize ISO or ClickHouse timestamp string
        let normalized_before = DateTime::parse_from_rfc3339(before)
            .map(|dt| dt.to_rfc3339())
            .unwrap_or_else(|_| before.to_string());
        let query = ChSelectQuery::new(
            "_id, time, attributes",
            "ChangeEventV1",
            vec![
                format!("primaryEntityId = '{}'", ch_escape(sid)),
                format!(
                    "time < parseDateTime64BestEffort('{}')",
                    ch_escape(&normalized_before)
                ),
            ],
            format!("ORDER BY time DESC LIMIT {PREVIOUS_CHANGES_SEARCHED}"),
        );
        let earlier = self.run_ch_select(&query).await.ok()?;
        for row in &earlier {
            let Some(attrs) = row.get("attributes").and_then(Value::as_object) else {
                continue;
            };
            let earlier_fields = extract_change_code_fields(attrs);
            if is_previous_deploy_of(current, &earlier_fields) {
                if let Some(sha) = earlier_fields.commit_sha {
                    return Some(sha);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_attribute_extraction_and_short_sha_match_node() {
        assert_eq!(
            short_commit_sha("abcdef0123456789abcdef0123456789abcdef01"),
            "abcdef0"
        );
        assert_eq!(short_commit_sha("v1.2.3"), "v1.2.3");
        for (src, expected_sub) in [
            ("api", "API"),
            ("service-version", "service.version"),
            ("kubernetes", "ReplicaSet"),
            ("app-platform", "app platform"),
            ("oneuptime-ai", "OneUptime AI"),
            ("runbook", "runbook"),
            ("cloud", "activity log"),
            ("cloud-health", "health events"),
            ("openstack", "OpenStack"),
            ("github", "GitHub"),
            ("custom-source", "custom-source"),
        ] {
            assert!(
                describe_change_source(src).contains(expected_sub),
                "source {src}"
            );
        }

        // format_change_code_json: single-commit fallback with PRs + uncompared base SHA
        let fallback_code = ChangeCode {
            repository: crate::change_code::ChangeRepository {
                owner: "acme".to_string(),
                name: "web".to_string(),
                provider: CodeRepositoryType::GitHub,
            },
            base_commit_sha: None,
            uncompared_base_commit_sha: Some("1111111111111111".to_string()),
            range: None,
            commit: Some(crate::change_code::CodeHostCommitSummary {
                sha: "2222222222222222".to_string(),
                message: "Hotfix auth".to_string(),
                author_name: "Alice".to_string(),
                author_login: Some("alice-gh".to_string()),
                date: None,
                pull_request_numbers: vec![99],
            }),
            pull_requests: vec![crate::change_code::CodeHostPullRequestSummary {
                number: 99,
                title: "Hotfix auth".to_string(),
                author_login: Some("alice-gh".to_string()),
                merged_at: Some("2026-12-20T00:00:00Z".to_string()),
                url: "https://github.com/acme/web/pull/99".to_string(),
            }],
            files: vec![crate::change_code::CodeHostCommitFile {
                path: "src/auth.rs".to_string(),
                status: "modified".to_string(),
                additions: Some(4),
                deletions: Some(2),
            }],
        };
        let formatted = format_change_code_json(&fallback_code);
        assert_eq!(formatted["repository"], json!("acme/web"));
        assert_eq!(formatted["uncomparedBaseCommitSha"], json!("1111111"));
        assert_eq!(formatted["pullRequests"][0]["number"], json!(99));
        assert_eq!(formatted["files"][0]["path"], json!("src/auth.rs"));

        let attrs = json!({
            "vcs.ref.head.revision": "abcdef0123456789abcdef0123456789abcdef01",
            "vcs.repository.url.full": "https://github.com/acme/checkout",
            "deployment.environment.name": "production",
            "service.version": "2.4.1",
            "oneuptime.change.previous_version": "2.4.0",
            "vcs.ref.head.name": "main",
            "vcs.change.id": "42",
            "oneuptime.change.source": "github"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let fields = extract_change_code_fields(&attrs);
        assert_eq!(
            fields.commit_sha.as_deref(),
            Some("abcdef0123456789abcdef0123456789abcdef01")
        );
        assert_eq!(fields.environment.as_deref(), Some("production"));
        let mut row = json!({
            "serviceId": "svc-1",
            "attributes": attrs
        });
        let names = HashMap::from([("svc-1".to_string(), "checkout".to_string())]);
        enrich_change_row(&mut row, &names);
        assert_eq!(row["serviceName"], "checkout");
        assert_eq!(row["commit"], "abcdef0");
        assert_eq!(row["version"], "2.4.1");
        assert_eq!(row["previousVersion"], "2.4.0");
        assert_eq!(row["recordedFrom"], "a GitHub webhook");
    }
}
