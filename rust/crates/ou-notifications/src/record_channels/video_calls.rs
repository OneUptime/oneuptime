//! Starts the video calls that matching Slack and Microsoft Teams workspace notification rules
//! ask for when an incident or alert opens, when an incident moves into an ongoing state, or
//! when a rule input changes on an open incident (Node's `VideoCallRuleExecutor`, `#15694`).
//!
//! - Matches rules with the same conditions as channel posting (`ChannelRule::matches`), Slack's
//!   rules first and Microsoft Teams' second, in rule order.
//! - A Slack huddle is held in the Slack channel the rule created for the record
//!   (`is_channel_of_rule`), or failing that the first existing Slack channel the rule posts to.
//! - Deduplicates to one call per source per record (`dedupe` and `has_call_for`).
//! - Creates each call as OneUptime's own write (`InteractionProps::root()`) with
//!   `workspaceNotificationRuleId`, which invokes `VideoCallCreateHooks` and `VideoCallHooks`.
//! - Writes every started or refused call to `WorkspaceNotificationLog` (`StartVideoCall`), and
//!   announces every failure in the record's dashboard feed (`VideoCallFailed`, red).

use std::collections::HashSet;

use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord, WorkspaceType};
use ou_db_pg::{find_table, InteractionProps};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{create_feed_item, FeedItem, FeedTable, RED_500};
use serde_json::{Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use super::log::{self, Action, Entry};
use super::reads::rules_for;
use super::record::{owner_ids_for, RecordFacts};
use super::rule::{is_channel_of_rule, ChannelRule};
use super::RecordChannels;
use crate::video_calls::{
    failed_feed_markdown, format_last_error, is_slack_id, slack_huddle_url, slack_team_id,
    ALERT_VIDEO_CALL_TABLE, INCIDENT_VIDEO_CALL_TABLE, SLACK_HUDDLE_PROVIDER,
};

/// `SLACK_HUDDLE_VIDEO_CALL_SOURCE`.
const SLACK_HUDDLE_SOURCE: &str = "SlackHuddle";

/// `IncidentFeed` table metadata for `VideoCallFailed`.
const INCIDENT_FEED_TABLE: FeedTable = FeedTable {
    table: "IncidentFeed",
    record_column: "incidentId",
    event_type_column: "incidentFeedEventType",
};

/// `AlertFeed` table metadata for `VideoCallFailed`.
const ALERT_FEED_TABLE: FeedTable = FeedTable {
    table: "AlertFeed",
    record_column: "alertId",
    event_type_column: "alertFeedEventType",
};

/// Channel resolved for a Slack huddle request.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HuddleChannel {
    id: String,
    name: String,
    team_id: Option<String>,
}

/// One matching rule's request for a video call (`VideoCallRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct VideoCallRequest {
    source: String,
    rule_id: String,
    rule_name: String,
    workspace_type: WorkspaceType,
    slack_channel: Option<HuddleChannel>,
    error: Option<String>,
}

/// A call already present on the incident or alert (`ExistingVideoCall`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExistingVideoCall {
    provider: Option<String>,
    join_url: Option<String>,
    video_call_connection_id: Option<String>,
}

/// `getRequestedVideoCallSource`: the source a rule asks for when `shouldStartVideoCall` is
/// `true` and `videoCallSource` is non-empty, else `None`.
pub(crate) fn requested_video_call_source(rule_json: &Value) -> Option<String> {
    if rule_json
        .get("shouldStartVideoCall")
        .and_then(Value::as_bool)
        != Some(true)
    {
        return None;
    }
    let source = rule_json
        .get("videoCallSource")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(source.to_owned())
}

fn is_slack_huddle_source(source: &str) -> bool {
    source == SLACK_HUDDLE_SOURCE
}

/// `VideoCallRuleExecutor.dedupe`: keeps failed requests so their failures are reported;
/// deduplicates valid requests by `huddle:{channelId}` or `connection:{source}`.
fn dedupe_requests(requests: Vec<VideoCallRequest>) -> Vec<VideoCallRequest> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut result = Vec::with_capacity(requests.len());
    for request in requests {
        let key = if request.error.is_some() {
            None
        } else if is_slack_huddle_source(&request.source) {
            Some(format!(
                "huddle:{}",
                request
                    .slack_channel
                    .as_ref()
                    .map(|ch| ch.id.as_str())
                    .unwrap_or_default()
            ))
        } else {
            Some(format!(
                "connection:{}",
                request.source.to_ascii_lowercase()
            ))
        };
        if let Some(key) = key {
            if !seen.insert(key) {
                continue;
            }
        }
        result.push(request);
    }
    result
}

/// `VideoCallRuleExecutor.hasCallFor`: whether `existing` already has the call `request` asks for.
fn has_call_for(
    request: &VideoCallRequest,
    existing: &[ExistingVideoCall],
    huddle_join_url: Option<&str>,
) -> bool {
    existing.iter().any(|call| {
        if is_slack_huddle_source(&request.source) {
            call.provider.as_deref() == Some(SLACK_HUDDLE_PROVIDER)
                && huddle_join_url
                    .is_some_and(|url| !url.is_empty() && call.join_url.as_deref() == Some(url))
        } else {
            call.video_call_connection_id
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(&request.source))
        }
    })
}

async fn load_existing_calls(
    pool: &PgPool,
    event_type: WorkspaceEventType,
    record_id: Uuid,
) -> Result<Vec<ExistingVideoCall>, sqlx::Error> {
    let (table_name, fk_col) = match event_type {
        WorkspaceEventType::Incident => (INCIDENT_VIDEO_CALL_TABLE, "incidentId"),
        WorkspaceEventType::Alert => (ALERT_VIDEO_CALL_TABLE, "alertId"),
        _ => return Ok(Vec::new()),
    };
    let sql = format!(
        r#"SELECT "provider", "joinUrl", "videoCallConnectionId"
           FROM "{table_name}"
           WHERE "{fk_col}" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC"#
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(record_id)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| ExistingVideoCall {
            provider: row.try_get::<Option<String>, _>("provider").ok().flatten(),
            join_url: row.try_get::<Option<String>, _>("joinUrl").ok().flatten(),
            video_call_connection_id: row
                .try_get::<Option<Uuid>, _>("videoCallConnectionId")
                .ok()
                .flatten()
                .map(|id| id.to_string()),
        })
        .collect())
}

impl RecordChannels {
    /// Starts the video calls matching Slack and Microsoft Teams notification rules ask for on an
    /// incident or alert (`VideoCallRuleExecutor.startCallsForIncident` / `startCallsForAlert`).
    /// Never fails the caller: every error is logged and announced cleanly.
    pub(crate) async fn start_video_calls_for_record(&self, record: &WorkspaceRecord) {
        if !matches!(
            record.event_type,
            WorkspaceEventType::Incident | WorkspaceEventType::Alert
        ) {
            return;
        }
        if let Err(error) = self.try_start_video_calls_for_record(record).await {
            tracing::error!(
                project_id = %record.project_id,
                record_id = %record.id,
                event_type = record.event_type.as_str(),
                %error,
                "Starting video calls for workspace rules failed"
            );
        }
    }

    async fn try_start_video_calls_for_record(
        &self,
        record: &WorkspaceRecord,
    ) -> Result<(), String> {
        let project_id = Uuid::try_parse(&record.project_id).map_err(|e| e.to_string())?;
        let record_id = Uuid::try_parse(&record.id).map_err(|e| e.to_string())?;

        let all_rules = rules_for(&self.pool, project_id, record.event_type)
            .await
            .map_err(|e| e.to_string())?;

        // Node evaluates Slack rules first, then Microsoft Teams rules, preserving rule order.
        let mut candidate_rules: Vec<ChannelRule> = Vec::new();
        for workspace_type in [WorkspaceType::Slack, WorkspaceType::MicrosoftTeams] {
            for rule in &all_rules {
                if rule.workspace_type == workspace_type {
                    candidate_rules.push(rule.clone());
                }
            }
        }
        // Fast path: if no Slack/Teams rule for this event type asks for a video call, read nothing else.
        if !candidate_rules
            .iter()
            .any(|rule| requested_video_call_source(&rule.json).is_some())
        {
            return Ok(());
        }

        let Some(facts) = RecordFacts::read(&self.pool, record)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        let owners = owner_ids_for(&self.pool, record, &candidate_rules)
            .await
            .map_err(|e| e.to_string())?;
        let values = facts.values(record, owners);

        let mut requests = Vec::new();
        for rule in &candidate_rules {
            if !rule.matches(&values) {
                continue;
            }
            let Some(source) = requested_video_call_source(&rule.json) else {
                continue;
            };
            let mut request = VideoCallRequest {
                source: source.clone(),
                rule_id: rule.id.clone(),
                rule_name: rule.name.clone(),
                workspace_type: rule.workspace_type,
                slack_channel: None,
                error: None,
            };
            if is_slack_huddle_source(&source) {
                if rule.workspace_type != WorkspaceType::Slack {
                    request.error = Some(
                        "A Slack huddle can only be started by a Slack notification rule."
                            .to_owned(),
                    );
                } else {
                    let channel = self
                        .slack_channel_for_huddle(project_id, rule, &facts)
                        .await;
                    if channel.is_none() {
                        request.error = Some(
                            "The rule neither created a Slack channel for this event nor posts to an existing Slack channel OneUptime can find, so there is no channel to hold the huddle in."
                                .to_owned(),
                        );
                    }
                    request.slack_channel = channel;
                }
            }
            requests.push(request);
        }

        if requests.is_empty() {
            return Ok(());
        }

        let mut existing_calls = load_existing_calls(&self.pool, record.event_type, record_id)
            .await
            .map_err(|e| e.to_string())?;

        for request in dedupe_requests(requests) {
            self.execute_video_call_request(
                record,
                project_id,
                record_id,
                &request,
                &mut existing_calls,
            )
            .await;
        }
        Ok(())
    }

    /// `VideoCallRuleExecutor.getSlackChannelForHuddle`: the Slack channel the rule created for
    /// the record (`is_channel_of_rule`), or failing that the first existing Slack channel the
    /// rule posts to that OneUptime can find.
    async fn slack_channel_for_huddle(
        &self,
        project_id: Uuid,
        rule: &ChannelRule,
        facts: &RecordFacts,
    ) -> Option<HuddleChannel> {
        if let Some(created) = facts.channels().iter().find(|channel| {
            channel.workspace_type == WorkspaceType::Slack
                && is_channel_of_rule(channel, &rule.id)
                && !channel.id.is_empty()
        }) {
            return Some(HuddleChannel {
                id: created.id.clone(),
                name: created.name.clone(),
                team_id: created.team_id.clone(),
            });
        }

        let existing_groups = rule.existing_channels();
        if existing_groups.is_empty() {
            return None;
        }
        let auth = self
            .posts
            .project_auth(project_id, WorkspaceType::Slack)
            .await
            .ok()
            .flatten()?;
        if auth.auth_token.trim().is_empty() {
            return None;
        }
        for group in existing_groups {
            for channel_name in group.names {
                let trimmed = channel_name.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match self
                    .posts
                    .find_slack_channel_by_name(
                        project_id,
                        &auth,
                        trimmed,
                        group.team_id.as_deref(),
                    )
                    .await
                {
                    Ok(Some(ch)) if is_slack_id(&ch.id) => {
                        return Some(HuddleChannel {
                            id: ch.id,
                            name: ch.name,
                            team_id: ch.team_id.or(group.team_id),
                        });
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::debug!(
                            project_id = %project_id,
                            channel = trimmed,
                            %error,
                            "Could not find Slack channel for a huddle"
                        );
                    }
                }
            }
        }
        None
    }

    async fn execute_video_call_request(
        &self,
        record: &WorkspaceRecord,
        project_id: Uuid,
        record_id: Uuid,
        request: &VideoCallRequest,
        existing_calls: &mut Vec<ExistingVideoCall>,
    ) {
        let outcome: Result<Option<(String, ExistingVideoCall)>, String> = async {
            if let Some(err) = &request.error {
                return Err(err.clone());
            }

            let mut huddle_join_url: Option<String> = None;
            if is_slack_huddle_source(&request.source) {
                let channel_id = request
                    .slack_channel
                    .as_ref()
                    .map(|c| c.id.as_str())
                    .unwrap_or_default();
                let channel_team = request
                    .slack_channel
                    .as_ref()
                    .and_then(|c| c.team_id.as_deref())
                    .filter(|tid| is_slack_id(tid))
                    .map(str::to_owned);
                let team_id = match channel_team {
                    Some(tid) => tid,
                    None => slack_team_id(&self.pool, project_id)
                        .await?
                        .ok_or_else(|| "Slack is not connected to this project.".to_owned())?,
                };
                huddle_join_url = Some(slack_huddle_url(&team_id, channel_id)?);
            } else if Uuid::parse_str(&request.source).is_err() {
                return Err(
                    "The rule names a video call connection that does not exist. Edit the rule and pick another one."
                        .to_owned(),
                );
            }

            if has_call_for(request, existing_calls, huddle_join_url.as_deref()) {
                return Ok(None);
            }

            let (call_table_name, fk_col) = match record.event_type {
                WorkspaceEventType::Incident => (INCIDENT_VIDEO_CALL_TABLE, "incidentId"),
                WorkspaceEventType::Alert => (ALERT_VIDEO_CALL_TABLE, "alertId"),
                _ => return Ok(None),
            };
            let call_table = find_table(call_table_name)
                .ok_or_else(|| format!("Table metadata missing for {call_table_name}."))?;

            let mut data = Map::new();
            data.insert(
                "projectId".to_owned(),
                Value::String(project_id.to_string()),
            );
            data.insert(fk_col.to_owned(), Value::String(record_id.to_string()));
            data.insert(
                "workspaceNotificationRuleId".to_owned(),
                Value::String(request.rule_id.clone()),
            );

            if is_slack_huddle_source(&request.source) {
                data.insert(
                    "provider".to_owned(),
                    Value::String(SLACK_HUDDLE_PROVIDER.to_owned()),
                );
                if let Some(ref url) = huddle_join_url {
                    data.insert("joinUrl".to_owned(), Value::String(url.clone()));
                }
                if let Some(ref ch) = request.slack_channel {
                    data.insert("externalMeetingId".to_owned(), Value::String(ch.id.clone()));
                }
            } else {
                data.insert(
                    "videoCallConnectionId".to_owned(),
                    Value::String(request.source.clone()),
                );
            }

            let created = self
                .service
                .create(call_table, data, &InteractionProps::root(), Vec::new())
                .await
                .map_err(|e| e.to_string())?;
            let join_url = created
                .record
                .get("joinUrl")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let provider = created
                .record
                .get("provider")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let conn_id = created
                .record
                .get("videoCallConnectionId")
                .and_then(ou_db_pg::relation_id::read);
            Ok(Some((
                join_url.clone(),
                ExistingVideoCall {
                    provider,
                    join_url: (!join_url.is_empty()).then_some(join_url),
                    video_call_connection_id: conn_id,
                },
            )))
        }
        .await;

        let channel_id = request
            .slack_channel
            .as_ref()
            .map(|ch| ch.id.as_str())
            .unwrap_or_default();
        let channel_name = request
            .slack_channel
            .as_ref()
            .map(|ch| ch.name.as_str())
            .unwrap_or_default();
        let log_message = FeedMarkdown::template(
            &["Video call for the **", "** workspace notification rule"],
            &[MarkdownArg::Text(&request.rule_name)],
        )
        .into_string();

        match outcome {
            Ok(None) => {}
            Ok(Some((join_url, created_call))) => {
                existing_calls.push(created_call);
                let status_message = format!("Video call started: {join_url}");
                let mut entry = Entry::new(
                    record,
                    request.workspace_type,
                    Action::StartVideoCall,
                    channel_id,
                    channel_name,
                );
                entry.message = Some(&log_message);
                entry.status_message = Some(&status_message);
                log::write(&self.pool, entry).await;
            }
            Err(error) => {
                let message = format_last_error(&error);
                tracing::error!(
                    project_id = %project_id,
                    rule_id = %request.rule_id,
                    error = %message,
                    "Could not start the video call of workspace rule"
                );
                let mut entry = Entry::new(
                    record,
                    request.workspace_type,
                    Action::StartVideoCall,
                    channel_id,
                    channel_name,
                );
                entry.message = Some(&log_message);
                entry.error = Some(&message);
                log::write(&self.pool, entry).await;

                self.announce_video_call_failure(record, &request.rule_name, &message)
                    .await;
            }
        }
    }

    /// `EventVideoCall.announceFailure`: dashboard-only feed item (`VideoCallFailed`, red).
    async fn announce_video_call_failure(
        &self,
        record: &WorkspaceRecord,
        rule_name: &str,
        error: &str,
    ) {
        let (feed_table, event_noun) = match record.event_type {
            WorkspaceEventType::Incident => (INCIDENT_FEED_TABLE, "Incident"),
            WorkspaceEventType::Alert => (ALERT_FEED_TABLE, "Alert"),
            _ => return,
        };
        let markdown = failed_feed_markdown(event_noun, rule_name, error).into_string();
        create_feed_item(
            &self.service,
            feed_table,
            FeedItem {
                record_id: record.id.clone(),
                project_id: record.project_id.clone(),
                event_type: "VideoCallFailed".to_owned(),
                feed_info_in_markdown: markdown,
                display_color: Some(RED_500.to_owned()),
                ..FeedItem::default()
            },
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requested_video_call_source_requires_switch_on_and_source() {
        assert_eq!(
            requested_video_call_source(&json!({
                "shouldStartVideoCall": true,
                "videoCallSource": " SlackHuddle ",
            }))
            .as_deref(),
            Some("SlackHuddle")
        );
        assert_eq!(
            requested_video_call_source(&json!({
                "shouldStartVideoCall": false,
                "videoCallSource": "SlackHuddle",
            })),
            None
        );
        assert_eq!(
            requested_video_call_source(&json!({
                "shouldStartVideoCall": true,
                "videoCallSource": "   ",
            })),
            None
        );
        assert_eq!(
            requested_video_call_source(&json!({
                "videoCallSource": "SlackHuddle",
            })),
            None
        );
    }

    #[test]
    fn dedupe_keeps_failures_and_deduplicates_connections_and_huddles() {
        let conn = Uuid::new_v4().to_string();
        let req =
            |source: &str, rule_id: &str, ch: Option<&str>, err: Option<&str>| VideoCallRequest {
                source: source.to_owned(),
                rule_id: rule_id.to_owned(),
                rule_name: rule_id.to_owned(),
                workspace_type: WorkspaceType::Slack,
                slack_channel: ch.map(|id| HuddleChannel {
                    id: id.to_owned(),
                    name: "inc".to_owned(),
                    team_id: None,
                }),
                error: err.map(str::to_owned),
            };
        let deduped = dedupe_requests(vec![
            req(&conn, "r1", None, None),
            req(&conn, "r2", None, None),
            req("SlackHuddle", "r3", Some("C1"), None),
            req("SlackHuddle", "r4", Some("C1"), None),
            req("SlackHuddle", "r5", Some("C2"), None),
            req("SlackHuddle", "r6", None, Some("missing channel")),
            req("SlackHuddle", "r7", None, Some("missing channel")),
        ]);
        let ids: Vec<&str> = deduped.iter().map(|r| r.rule_id.as_str()).collect();
        assert_eq!(ids, vec!["r1", "r3", "r5", "r6", "r7"]);
    }

    #[test]
    fn has_call_for_checks_existing_connection_and_huddle() {
        let conn = Uuid::new_v4().to_string();
        let existing = vec![
            ExistingVideoCall {
                provider: Some("Zoom".to_owned()),
                join_url: Some("https://zoom.us/j/1".to_owned()),
                video_call_connection_id: Some(conn.clone()),
            },
            ExistingVideoCall {
                provider: Some("SlackHuddle".to_owned()),
                join_url: Some("https://app.slack.com/huddle/T1/C1".to_owned()),
                video_call_connection_id: None,
            },
        ];
        let conn_req = VideoCallRequest {
            source: conn,
            rule_id: "r1".to_owned(),
            rule_name: "r1".to_owned(),
            workspace_type: WorkspaceType::Slack,
            slack_channel: None,
            error: None,
        };
        assert!(has_call_for(&conn_req, &existing, None));

        let huddle_req = VideoCallRequest {
            source: "SlackHuddle".to_owned(),
            rule_id: "r2".to_owned(),
            rule_name: "r2".to_owned(),
            workspace_type: WorkspaceType::Slack,
            slack_channel: Some(HuddleChannel {
                id: "C1".to_owned(),
                name: "inc".to_owned(),
                team_id: None,
            }),
            error: None,
        };
        assert!(has_call_for(
            &huddle_req,
            &existing,
            Some("https://app.slack.com/huddle/T1/C1")
        ));
        assert!(!has_call_for(
            &huddle_req,
            &existing,
            Some("https://app.slack.com/huddle/T1/C2")
        ));
    }
}
