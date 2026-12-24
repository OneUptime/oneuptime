//! What a person decided about a fix stands on the feed of its incident or alert, with who it was
//! and in which chat, and the record's channels hear of it: an approval, the first of two, and
//! the dismissal of a fix that ran in part. The feed also says who let a fix be tried again.

use std::sync::Arc;

use axum::http::StatusCode;
use chrono::Utc;
use ou_ai::auto_remediation::chat_actions::AiRemediationApprovalPresses;
use ou_ai::auto_remediation::chat_message::encode_action_value;
use ou_ai::unified_approval::UnifiedApprovalDecisionAction::{self, Approve, Dismiss};
use ou_ai::unified_approval::{
    ApprovalContext, ApprovalSource, AutoRemediationApprovals, UnifiedApprovalDecisionRequest,
};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::UserPermission;
use ou_notifications::chat_members::ChatMember;
use ou_notifications::remediation_approval::{
    RemediationApprovalPresses, RemediationPress, RemediationPressOutcome, DISMISS_REMEDIATION,
    SUBMIT_APPROVE_REMEDIATION, VIEW_APPROVE_REMEDIATION,
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::approval::{cluster, props_of, Member, Server};
use crate::support::{TestResult, World};

const SAFE: &str = "kubectl rollout restart deployment/checkout -n shop";
const RISKIER: &str = "kubectl set image deployment/checkout checkout=shop/checkout:v1 -n shop";

/// What whoever gave the first of two approvals is told when they press again.
const APPROVED_FIRST: &str = "You already approved this fix. It holds a riskier change, and this project asks two people to approve one, so it runs once someone else approves it too.";

/// Where a person decides about a fix.
#[derive(Debug, Clone, Copy)]
enum Place {
    /// On its card.
    Card,
    /// In the list of approvals.
    Inbox,
    /// In its message in a chat.
    Chat(WorkspaceType),
}

/// Every place, and how an entry names it.
const PLACES: [(Place, &str); 5] = [
    (Place::Card, ""),
    (Place::Inbox, ""),
    (Place::Chat(WorkspaceType::Slack), " from Slack"),
    (
        Place::Chat(WorkspaceType::MicrosoftTeams),
        " from Microsoft Teams",
    ),
    (Place::Chat(WorkspaceType::Mattermost), " from Mattermost"),
];

/// What a fix runs.
#[derive(Debug, Clone, Copy)]
enum Runs<'a> {
    /// The runbook "Restart checkout".
    Runbook,
    /// These commands on a cluster.
    Commands(&'a [&'a str]),
    /// One change through an MCP server.
    McpChange,
}

/// What is said of a fix: on which incident or alert, in which words, and who they follow.
type Line = (Uuid, String, Option<Uuid>);

/// Somebody who may decide about every fix, as each place knows them.
struct Somebody {
    member: Member,
    in_chat: ChatMember,
}

/// The places where fixes of the world are decided about, and what fixes run on.
struct Desk<'a> {
    world: &'a World,
    server: Server<'a>,
    inbox: AutoRemediationApprovals,
    chats: AiRemediationApprovalPresses,
    cluster: Uuid,
    agent: Uuid,
    runbook: Uuid,
    mcp_server: Uuid,
}

impl<'a> Desk<'a> {
    async fn new(world: &'a World) -> TestResult<Self> {
        let cluster = cluster(world).await?;
        let agent = sqlx::query_scalar(
            r#"SELECT "_id" FROM "KubernetesAiAgent" WHERE "kubernetesClusterId" = $1"#,
        )
        .bind(cluster)
        .fetch_one(&world.pool)
        .await?;
        let mcp_server = sqlx::query_scalar(
            r#"INSERT INTO "ExternalMcpServer" (version, "projectId", name, url, "isEnabled")
               VALUES (1, $1, 'kagent', 'https://mcp.example.com/mcp', TRUE) RETURNING "_id""#,
        )
        .bind(world.project_id)
        .fetch_one(&world.pool)
        .await?;
        let service = Arc::clone(&world.services.db);
        Ok(Self {
            world,
            server: Server::with(world, |state| {
                state.with_workspace_messaging(world.channels.clone())
            }),
            inbox: AutoRemediationApprovals::new(world.pool.clone(), Arc::clone(&service))
                .with_workspace_messaging(world.channels.clone(), None),
            chats: AiRemediationApprovalPresses::new(
                world.pool.clone(),
                service,
                world.channels.clone(),
                None,
                None,
            ),
            cluster,
            agent,
            runbook: world.runbook("Restart checkout").await?,
            mcp_server,
        })
    }

    /// Whether the project asks two people to approve a riskier fix.
    async fn two_people_approve(&self, is_on: bool) -> TestResult {
        sqlx::query(
            r#"UPDATE "Project" SET "requireTwoApprovalsForRiskierFixes" = $2 WHERE "_id" = $1"#,
        )
        .bind(self.world.project_id)
        .bind(is_on)
        .execute(&self.world.pool)
        .await?;
        Ok(())
    }

    async fn somebody(&self, name: &str) -> TestResult<Somebody> {
        let permissions = vec![UserPermission::allow("ProjectOwner")];
        let member = self.server.member(permissions.clone()).await?;
        sqlx::query(r#"UPDATE "User" SET name = $2 WHERE "_id" = $1"#)
            .bind(member.id)
            .bind(name)
            .execute(&self.world.pool)
            .await?;
        let in_chat = ChatMember {
            project_id: self.world.project_id,
            user_id: member.id,
            props: props_of(self.world, &member, permissions),
        };
        Ok(Somebody { member, in_chat })
    }

    /// The record a fix is for: the alert, or the incident.
    fn record(&self, of_alert: bool) -> Uuid {
        if of_alert {
            self.world.alert_id
        } else {
            self.world.incident_id
        }
    }

    /// A fix that waits for approval.
    async fn fix(&self, runs: Runs<'_>, of_alert: bool) -> TestResult<Uuid> {
        let runbook = matches!(runs, Runs::Runbook).then_some(self.runbook);
        let commands = match runs {
            Runs::Commands(commands) => {
                let commands: Vec<Value> = (1..)
                    .zip(commands)
                    .map(|(sequence, command): (i32, _)| {
                        json!({
                            "sequence": sequence,
                            "stepType": "Kubectl",
                            "runnerId": self.agent,
                            "runnerNameSnapshot": "Kubernetes AI agent",
                            "kubernetesClusterId": self.cluster,
                            "kubernetesClusterNameSnapshot": "production",
                            "command": command,
                            "policyVerdict": "RequiresApproval"
                        })
                    })
                    .collect();
                Some(json!({ "commands": commands }))
            }
            _ => None,
        };
        let changes = matches!(runs, Runs::McpChange).then(|| {
            json!({"calls": [{
                "sequence": 1,
                "serverId": self.mcp_server,
                "serverNameSnapshot": "kagent",
                "toolName": "restart_deployment",
                "arguments": { "name": "checkout" },
                "status": "Proposed"
            }]})
        });
        let kind = match runs {
            Runs::Runbook => "Runbook",
            Runs::Commands(_) => "CommandPlan",
            Runs::McpChange => "McpToolCalls",
        };
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
                   "alertId", status, "executionMode", "suggestionType", "runbookId",
                   "runbookNameSnapshot", "commandPlan", "mcpToolCallPlan")
               VALUES (1, $1, $2, $3, 'Suggested', 'Suggest', $4, $5, $6, $7, $8)
               RETURNING "_id""#,
        )
        .bind(self.world.project_id)
        .bind((!of_alert).then_some(self.world.incident_id))
        .bind(of_alert.then_some(self.world.alert_id))
        .bind(kind)
        .bind(runbook)
        .bind(runbook.map(|_| "Restart checkout"))
        .bind(commands)
        .bind(changes)
        .fetch_one(&self.world.pool)
        .await?)
    }

    /// A fix of `kind` whose run stopped before it did anything, for the rule or the round `name`,
    /// on `cluster` or on a resource of the type `resource` when it is theirs.
    async fn stopped_fix(
        &self,
        kind: &str,
        name: Option<&str>,
        cluster: Option<Uuid>,
        resource: Option<&str>,
        of_alert: bool,
    ) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"WITH run AS (
                   INSERT INTO "AIRun" (version, "projectId", "runType", status, "attemptCount",
                       "handedBackCount", "codeFixRecommendation", "triggeredByIncidentId",
                       "triggeredByAlertId")
                   VALUES (1, $1, CASE $4 WHEN 'Runbook' THEN 'RemediationPlan'
                       ELSE 'RemediationExecution' END, 'Error', 1, 0, 'NotRecommended', $2, $3)
                   RETURNING "_id"
               )
               INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
                   "alertId", status, "executionMode", "suggestionType", "aiRunId",
                   "ruleNameSnapshot", "kubernetesClusterId", "resourceType", "resourceId")
               SELECT 1, $1, $2, $3, 'NoneApplicable', 'Suggest', $4, "_id", $5, $6, $7, $8
                 FROM run
               RETURNING "_id""#,
        )
        .bind(self.world.project_id)
        .bind((!of_alert).then_some(self.world.incident_id))
        .bind(of_alert.then_some(self.world.alert_id))
        .bind(kind)
        .bind(name)
        .bind(cluster)
        .bind(resource)
        .bind(resource.map(|_| Uuid::new_v4()))
        .fetch_one(&self.world.pool)
        .await?)
    }

    /// `who` presses Try again on `fix`: how its new run stands.
    async fn try_again(&self, fix: Uuid, who: &Somebody) -> TestResult<String> {
        let path = "/api/auto-remediation/round-try-again";
        let body = json!({ "suggestionId": fix });
        let (status, _, answer) = self.server.post(path, body, &who.member).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let run = Uuid::parse_str(answer["runId"].as_str().unwrap_or_default())?;
        Ok(sqlx::query_scalar(
            r#"SELECT status FROM "AIRun"
                WHERE "_id" = $1 AND "triggeredByAutoRemediationSuggestionId" = $2"#,
        )
        .bind(run)
        .bind(fix)
        .fetch_one(&self.world.pool)
        .await?)
    }

    /// `who` decides about `fix` at `place`: what they are told when nothing was done.
    async fn decide(
        &self,
        place: Place,
        action: UnifiedApprovalDecisionAction,
        fix: Uuid,
        who: &Somebody,
    ) -> TestResult<Option<String>> {
        match place {
            Place::Card => {
                let (status, answer) = self.press(action, json!({}), fix, who).await?;
                Ok((status != StatusCode::OK).then_some(answer))
            }
            Place::Inbox => self.decide_in_inbox(action, None, fix, who).await,
            Place::Chat(chat) => self.decide_in_chat(chat, action, fix, who).await,
        }
    }

    /// `who` presses the button of the fix's card, which sends `more` with it.
    async fn press(
        &self,
        action: UnifiedApprovalDecisionAction,
        more: Value,
        fix: Uuid,
        who: &Somebody,
    ) -> TestResult<(StatusCode, String)> {
        let path = match action {
            Approve => "/api/auto-remediation/approve",
            Dismiss => "/api/auto-remediation/dismiss",
        };
        let mut body = more;
        body["suggestionId"] = json!(fix);
        let (status, _, answer) = self.server.post(path, body, &who.member).await?;
        let told = answer["message"].as_str().unwrap_or_default().to_string();
        Ok((status, told))
    }

    async fn decide_in_inbox(
        &self,
        action: UnifiedApprovalDecisionAction,
        offered_as: Option<&str>,
        fix: Uuid,
        who: &Somebody,
    ) -> TestResult<Option<String>> {
        let context = ApprovalContext::new(
            &self.world.project_id.to_string(),
            &who.member.id.to_string(),
            &who.in_chat.props,
            Utc::now(),
        );
        let fix = fix.to_string();
        let waiting = self.inbox.find(&context, &fix).await?;
        let waiting = waiting.ok_or("the fix is not in the list of approvals")?;
        let decision = UnifiedApprovalDecisionRequest {
            action,
            plan_fingerprint: waiting.plan_fingerprint.clone(),
            reason: None,
            expected_approval_step: offered_as.map(str::to_string),
            targets: None,
            tool_decisions: None,
            from: None,
        };
        let decided = self.inbox.decide(&context, &fix, &decision, &waiting).await;
        Ok(decided.err().map(|refusal| refusal.to_string()))
    }

    async fn decide_in_chat(
        &self,
        chat: WorkspaceType,
        action: UnifiedApprovalDecisionAction,
        fix: Uuid,
        who: &Somebody,
    ) -> TestResult<Option<String>> {
        let press = async |action_id: &str, value: &str| {
            let press = RemediationPress {
                member: &who.in_chat,
                action_id,
                value,
                workspace_type: chat,
            };
            self.chats.press(press).await
        };
        // What the dialog sends names the fix as it was shown.
        let button = encode_action_value(fix, "0000000000000000", None);
        let shown = match press(VIEW_APPROVE_REMEDIATION, &button).await {
            RemediationPressOutcome::Dialog(dialog) => dialog.value,
            RemediationPressOutcome::Answer { markdown, .. } => {
                return Ok(Some(markdown.replace('\\', "")))
            }
        };
        let action_id = match action {
            Approve => SUBMIT_APPROVE_REMEDIATION,
            Dismiss => DISMISS_REMEDIATION,
        };
        match press(action_id, &shown).await {
            RemediationPressOutcome::Answer {
                markdown,
                log_button_action,
                ..
            } => Ok(log_button_action
                .is_none()
                .then(|| markdown.replace('\\', ""))),
            other => Err(format!("the press was not answered: {other:?}").into()),
        }
    }

    /// Every entry of the two feeds so far, and every message of their records' channels.
    async fn said(&self) -> TestResult<(Vec<Line>, Vec<Line>)> {
        let entries: Vec<Line> = sqlx::query_as(
            r#"SELECT "recordId", "feedInfoInMarkdown", "userId" FROM (
                   SELECT "incidentId" AS "recordId", "feedInfoInMarkdown", "userId", "createdAt"
                     FROM "IncidentFeed"
                   UNION ALL
                   SELECT "alertId", "feedInfoInMarkdown", "userId", "createdAt" FROM "AlertFeed"
               ) AS entry ORDER BY "createdAt""#,
        )
        .fetch_all(&self.world.pool)
        .await?;
        let messages = self.world.channels.posted().into_iter();
        let messages = messages.map(|message| -> TestResult<Line> {
            let person = message.author_user_id.as_deref().map(Uuid::parse_str);
            let record = Uuid::parse_str(&message.record.id)?;
            Ok((record, message.markdown, person.transpose()?))
        });
        Ok((entries, messages.collect::<TestResult<_>>()?))
    }

    /// `who` decides about `fix` at `place`, and it is done: what the feeds and the channels said
    /// of it.
    async fn hear(
        &self,
        place: Place,
        action: UnifiedApprovalDecisionAction,
        fix: Uuid,
        who: &Somebody,
    ) -> TestResult<(Vec<Line>, Vec<Line>)> {
        let (entries, messages) = self.said().await?;
        let refused = self.decide(place, action, fix, who).await?;
        assert_eq!(refused, None, "{place:?}");
        let (all_entries, all_messages) = self.said().await?;
        Ok((
            all_entries[entries.len()..].to_vec(),
            all_messages[messages.len()..].to_vec(),
        ))
    }

    async fn status(&self, fix: Uuid) -> TestResult<Value> {
        Ok(self.world.fix(fix).await?["status"].clone())
    }
}

/// Wherever the first of two approvals is given, the feed says who gave it and that another is
/// needed, and the channels hear it as a new message. Whoever gave it cannot give the second.
#[tokio::test]
async fn the_first_of_two_approvals_is_told_to_everyone_who_could_give_the_second() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let desk = Desk::new(&world).await?;
    desk.two_people_approve(true).await?;
    let maya = desk.somebody("Maya Chen").await?;
    for (place, from) in PLACES {
        for (runs, of_alert, words) in [
            (
                Runs::Commands(&[SAFE, RISKIER]),
                false,
                format!("⚡ Approved the **AI command plan**{from}. It holds a riskier change, so it runs once someone else approves it too."),
            ),
            (
                Runs::McpChange,
                true,
                format!("⚡ Approved the **fix through MCP servers**{from}. It changes something through an MCP server, so its changes are made once someone else approves it too."),
            ),
        ] {
            let fix = desk.fix(runs, of_alert).await?;
            let line = (desk.record(of_alert), words, Some(maya.member.id));
            let heard = desk.hear(place, Approve, fix, &maya).await?;
            assert_eq!(heard, (vec![line.clone()], vec![line]), "{place:?}");
            assert_eq!(desk.status(fix).await?, json!("Suggested"));

            let said = desk.said().await?;
            let again = desk.decide(place, Approve, fix, &maya).await?;
            assert_eq!(again.as_deref(), Some(APPROVED_FIRST), "{place:?}");
            assert_eq!(desk.said().await?, said, "{place:?}");
            assert_eq!(desk.status(fix).await?, json!("Suggested"));
        }
    }
    Ok(())
}

/// The approval that runs a fix names what it runs and who gave it, on an incident and on an
/// alert.
#[tokio::test]
async fn an_approval_says_who_approved_which_fix_and_from_where() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let desk = Desk::new(&world).await?;
    let maya = desk.somebody("Maya Chen").await?;
    for (place, from) in PLACES {
        for (runs, words) in [
            (
                Runs::Runbook,
                format!("⚡ Approved the **auto-remediation suggestion**{from}: runbook \"Restart checkout\" was started."),
            ),
            (
                Runs::Commands(&[RISKIER]),
                format!("⚡ Approved the **AI command plan**{from}: 1 command is being run. Verification will watch the monitors for recovery."),
            ),
            (
                Runs::Commands(&[SAFE, RISKIER, SAFE]),
                format!("⚡ Approved the **AI command plan**{from}: 3 commands are being run. Verification will watch the monitors for recovery."),
            ),
            (
                Runs::McpChange,
                format!("⚡ Approved the **fix through MCP servers**{from} (1 change). The changes are being made; verification will watch the monitors for recovery."),
            ),
        ] {
            for of_alert in [false, true] {
                let fix = desk.fix(runs, of_alert).await?;
                let line = (desk.record(of_alert), words.clone(), Some(maya.member.id));
                let heard = desk.hear(place, Approve, fix, &maya).await?;
                assert_eq!(heard, (vec![line.clone()], vec![line]), "{place:?}");
                assert_eq!(desk.status(fix).await?, json!("Approved"));
            }
        }
    }
    Ok(())
}

/// The second of two approvals says whose came first, or that there was one when their name
/// cannot be read any more.
#[tokio::test]
async fn the_second_of_two_approvals_says_who_approved_first() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let desk = Desk::new(&world).await?;
    desk.two_people_approve(true).await?;
    let maya = desk.somebody("Maya *Chen*").await?;
    let noah = desk.somebody("Noah Fischer").await?;
    for (first, from, is_there) in [
        (", after **Maya \\*Chen\\*** approved it first", "", true),
        (", the second of two approvals", " from Slack", false),
    ] {
        let place = if from.is_empty() {
            Place::Card
        } else {
            Place::Chat(WorkspaceType::Slack)
        };
        for (runs, words) in [
            (
                Runs::Commands(&[RISKIER]),
                format!("⚡ Approved the **AI command plan**{from}{first}: 1 command is being run. Verification will watch the monitors for recovery."),
            ),
            (
                Runs::McpChange,
                format!("⚡ Approved the **fix through MCP servers**{from}{first} (1 change). The changes are being made; verification will watch the monitors for recovery."),
            ),
        ] {
            let fix = desk.fix(runs, false).await?;
            desk.hear(Place::Card, Approve, fix, &maya).await?;
            sqlx::query(
                r#"UPDATE "User" SET "deletedAt" = CASE WHEN $2 THEN NULL ELSE now() END
                    WHERE "_id" = $1"#,
            )
            .bind(maya.member.id)
            .bind(is_there)
            .execute(&world.pool)
            .await?;
            let line = (world.incident_id, words, Some(noah.member.id));
            let heard = desk.hear(place, Approve, fix, &noah).await?;
            assert_eq!(heard, (vec![line.clone()], vec![line]));
            assert_eq!(desk.status(fix).await?, json!("Approved"));
        }
    }
    Ok(())
}

/// A dismissal says who dismissed what, and from where. The channels hear of it only when some
/// of the fix ran before: what becomes of that is for a person to decide.
#[tokio::test]
async fn a_dismissal_says_who_dismissed_which_fix_and_from_where() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let desk = Desk::new(&world).await?;
    let maya = desk.somebody("Maya Chen").await?;
    for (place, from) in PLACES {
        for (runs, of_alert, what) in [
            (
                Runs::Runbook,
                false,
                "runbook \"Restart checkout\" will not be run.",
            ),
            (
                Runs::Commands(&[SAFE]),
                true,
                "the AI-composed command plan will not be run.",
            ),
            (
                Runs::McpChange,
                false,
                "the fix through MCP servers will not be made.",
            ),
        ] {
            let fix = desk.fix(runs, of_alert).await?;
            let words = format!("⚡ Dismissed the **auto-remediation suggestion**{from}: {what}");
            let line = (desk.record(of_alert), words, Some(maya.member.id));
            let heard = desk.hear(place, Dismiss, fix, &maya).await?;
            assert_eq!(heard, (vec![line], Vec::new()), "{place:?}");
            assert_eq!(desk.status(fix).await?, json!("Dismissed"));
        }
    }

    // A run that fixes without asking made one of its two changes, and is still at it.
    let fix = desk.fix(Runs::Commands(&[SAFE, RISKIER]), false).await?;
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
              SET status = 'Planning', "executionMode" = 'FullAuto',
                  "commandPlan" = jsonb_set("commandPlan", '{commands,0,execution}', $2)
            WHERE "_id" = $1"#,
    )
    .bind(fix)
    .bind(json!({ "status": "Succeeded" }))
    .execute(&world.pool)
    .await?;
    let line = (
        world.incident_id,
        "⚠️ Dismissed the **auto-remediation suggestion**, but **1 command had ALREADY run.** No further commands will run and nothing was rolled back automatically. Review the executed commands and their output on the suggestion.".to_string(),
        Some(maya.member.id),
    );
    let heard = desk.hear(Place::Card, Dismiss, fix, &maya).await?;
    assert_eq!(heard, (vec![line.clone()], vec![line]));
    Ok(())
}

/// Once somebody let a fix be tried again, the feed says who, which fix, and what it had not found
/// before it stopped. The channels hear nothing of it, and it is tried again also when the feed
/// takes no entry.
#[tokio::test]
async fn the_feed_says_who_let_which_fix_be_tried_again() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let desk = Desk::new(&world).await?;
    let maya = desk.somebody("Maya Chen").await?;
    let on_cluster = "AI remediation for cluster \"production\"";
    let on_host = "AI remediation for Docker host \"web-1\" (round 2)";
    for (kind, name, cluster, resource, source, found) in [
        (
            "CommandPlan",
            Some("Restart *checkout*"),
            None,
            None,
            "AI rule \"Restart \\*checkout\\*\"",
            "found a fix",
        ),
        (
            "McpToolCalls",
            None,
            None,
            None,
            "AI rule \"AI rule\"",
            "found a fix",
        ),
        (
            "Runbook",
            Some("Checkout runbooks"),
            None,
            None,
            "AI rule \"Checkout runbooks\"",
            "picked a runbook",
        ),
        (
            "CommandPlan",
            Some(on_cluster),
            Some(desk.cluster),
            None,
            on_cluster,
            "found a fix",
        ),
        (
            "CommandPlan",
            Some(on_host),
            None,
            Some("DockerHost"),
            on_host,
            "found a fix",
        ),
    ] {
        for of_alert in [false, true] {
            let fix = desk
                .stopped_fix(kind, name, cluster, resource, of_alert)
                .await?;
            let (entries, messages) = desk.said().await?;
            assert_eq!(desk.try_again(fix, &maya).await?, "Queued");
            let words = format!(
                "⚡ Asked OneUptime AI to try **{source}** again: it stopped before it {found}."
            );
            let line = (desk.record(of_alert), words, Some(maya.member.id));
            let (now, told) = desk.said().await?;
            assert_eq!(now[entries.len()..], [line]);
            assert_eq!(told, messages);
            assert_eq!(desk.status(fix).await?, json!("Planning"));
        }
    }

    sqlx::query(
        r#"ALTER TABLE "IncidentFeed" ADD CONSTRAINT "takes_no_entry" CHECK (FALSE) NOT VALID"#,
    )
    .execute(&world.pool)
    .await?;
    let fix = desk
        .stopped_fix("CommandPlan", Some("Restart checkout"), None, None, false)
        .await?;
    let said = desk.said().await?;
    assert_eq!(desk.try_again(fix, &maya).await?, "Queued");
    assert_eq!(desk.said().await?, said);
    assert_eq!(desk.status(fix).await?, json!("Planning"));
    Ok(())
}

/// A press of Approve does what it was offered as, or nothing: the Dashboard says who approved
/// meanwhile, or how many approvals the fix needs now, as the chats do.
#[tokio::test]
async fn a_press_that_would_do_something_else_now_says_why_nothing_was_done() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let desk = Desk::new(&world).await?;
    desk.two_people_approve(true).await?;
    let maya = desk.somebody("Maya Chen").await?;
    let noah = desk.somebody("Noah Fischer").await?;
    let fix = desk.fix(Runs::Commands(&[RISKIER]), false).await?;
    desk.hear(Place::Card, Approve, fix, &maya).await?;
    let said = desk.said().await?;
    let press = async |offered_as: &str| {
        let more = json!({ "expectedApprovalStep": offered_as });
        desk.press(Approve, more, fix, &noah).await
    };

    let maya_did = "Maya Chen approved this fix while you were reviewing it, so approving it now would run it. Nothing was done: review it again before you approve.";
    assert_eq!(
        press("first").await?,
        (StatusCode::CONFLICT, maya_did.to_string())
    );
    let in_inbox = desk
        .decide_in_inbox(Approve, Some("first"), fix, &noah)
        .await?;
    assert_eq!(in_inbox.as_deref(), Some(maya_did));
    assert_eq!(
        press("the last").await?,
        (
            StatusCode::BAD_REQUEST,
            "This approval does not say what it was offered as, so nothing was done. Review the fix again before you approve.".to_string()
        )
    );
    // The project asks one person again.
    desk.two_people_approve(false).await?;
    assert_eq!(
        press("first").await?,
        (
            StatusCode::CONFLICT,
            "One approval now runs this fix, so yours would run it. Nothing was done: review it again before you approve.".to_string()
        )
    );
    // Two, and nobody has approved the fix as it is now.
    desk.two_people_approve(true).await?;
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "firstApprovedPlanFingerprint" = 'aaaaaaaaaaaaaaaa'
            WHERE "_id" = $1"#,
    )
    .bind(fix)
    .execute(&world.pool)
    .await?;
    assert_eq!(
        press("only").await?,
        (
            StatusCode::CONFLICT,
            "This fix now needs two people to approve it, and yours would be the first. Nothing was done: review it again before you approve.".to_string()
        )
    );
    assert_eq!(desk.status(fix).await?, json!("Suggested"));
    assert_eq!(desk.said().await?, said);
    Ok(())
}

/// Two presses at the same moment, on the fix as both were shown it: one is the first approval,
/// and the other does nothing. Where neither says what it was offered as, the other is the second.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn of_two_presses_at_once_one_is_the_first_approval() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let desk = Desk::new(&world).await?;
    desk.two_people_approve(true).await?;
    let maya = desk.somebody("Maya Chen").await?;
    let noah = desk.somebody("Noah Fischer").await?;
    let while_you = "approved this fix while you were reviewing it, so approving it now would run it. Nothing was done: review it again before you approve.";
    for (first, second, refusals) in [
        (
            &maya,
            &noah,
            [
                format!("Maya Chen {while_you}"),
                format!("Noah Fischer {while_you}"),
            ],
        ),
        (
            &maya,
            &maya,
            [APPROVED_FIRST.to_string(), APPROVED_FIRST.to_string()],
        ),
    ] {
        let fix = desk.fix(Runs::Commands(&[RISKIER]), false).await?;
        let said = desk.said().await?;
        let offered = json!({ "expectedApprovalStep": "first" });
        let (one, other) = tokio::join!(
            desk.press(Approve, offered.clone(), fix, first),
            desk.press(Approve, offered.clone(), fix, second)
        );
        let (one, other) = (one?, other?);
        let refused = match (one.0, other.0) {
            (StatusCode::OK, _) => other.1,
            (_, StatusCode::OK) => one.1,
            _ => return Err(format!("neither approved it: {one:?}, {other:?}").into()),
        };
        assert!(refusals.contains(&refused), "{refused}");
        let now = desk.said().await?;
        assert_eq!(now.0.len(), said.0.len() + 1, "{now:?}");
        assert_eq!(now.1.len(), said.1.len() + 1, "{now:?}");
        assert_eq!(desk.status(fix).await?, json!("Suggested"));
    }

    let fix = desk.fix(Runs::Commands(&[RISKIER]), false).await?;
    let said = desk.said().await?;
    let (one, other) = tokio::join!(
        desk.press(Approve, json!({}), fix, &maya),
        desk.press(Approve, json!({}), fix, &noah)
    );
    assert_eq!((one?.0, other?.0), (StatusCode::OK, StatusCode::OK));
    let now = desk.said().await?;
    assert_eq!(now.0.len(), said.0.len() + 2, "{now:?}");
    assert_eq!(desk.status(fix).await?, json!("Approved"));
    Ok(())
}

/// A fix somebody decided about already is not approved or dismissed again, and nothing more is
/// said of it.
#[tokio::test]
async fn a_decided_fix_is_not_decided_again() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let desk = Desk::new(&world).await?;
    let maya = desk.somebody("Maya Chen").await?;
    for (action, status) in [(Approve, "Approved"), (Dismiss, "Dismissed")] {
        let fix = desk.fix(Runs::Runbook, false).await?;
        desk.hear(Place::Card, action, fix, &maya).await?;
        let said = desk.said().await?;
        for (press, can) in [
            (Approve, "Only suggested remediations can be approved"),
            (
                Dismiss,
                "Only suggested or planning remediations can be dismissed",
            ),
        ] {
            assert_eq!(
                desk.press(press, json!({}), fix, &maya).await?,
                (
                    StatusCode::BAD_REQUEST,
                    format!("{can} — this one is {status}.")
                )
            );
        }
        assert_eq!(desk.said().await?, said);
    }
    Ok(())
}
