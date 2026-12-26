//! A round of OneUptime AI on a cluster or another resource, from its start to what its fix came
//! to: one that nobody was asked about resolves its incident or alert once the fix helped, one
//! that somebody approved leaves that to them. The round after a fix that did not help asks
//! first, except under Bypass approval. Each keeps to the AI rules that let the first one start.

use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_ai::auto_remediation::verifier::{verify_remediations, VerificationReport};
use ou_ai::remediation::MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR;
use ou_ai::{evaluate_rules_for_alert, evaluate_rules_for_incident};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::code_repositories::REPOSITORIES;
use crate::command_rounds::{seed_cluster, seed_docker_host, seed_second_incident, FakeAgent};
use crate::mcp_round::FakeServer;
use crate::plan::{Answer, ScriptedModel};
use crate::support::{TestResult, World};

pub(crate) const EXECUTE: &str = "execute_remediation_command";
pub(crate) const PROPOSE: &str = "propose_remediation_commands";

/// What a round is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum On {
    Cluster,
    DockerHost,
}

const BOTH: [On; 2] = [On::Cluster, On::DockerHost];

impl On {
    fn table(self) -> &'static str {
        match self {
            Self::Cluster => "KubernetesCluster",
            Self::DockerHost => "DockerHost",
        }
    }

    /// A change that is safe there, and one that is riskier.
    pub(crate) fn changes(self) -> (&'static str, &'static str) {
        match self {
            Self::Cluster => (
                "kubectl rollout restart deployment/api -n shop",
                "kubectl set image deployment/api api=shop/api:v2 -n shop",
            ),
            Self::DockerHost => (
                "docker restart api-gateway",
                "docker update --memory 1g api-gateway",
            ),
        }
    }

    /// The name of a round there.
    fn round_name(self) -> &'static str {
        match self {
            Self::Cluster => "AI remediation for cluster \"prod\"",
            Self::DockerHost => "AI remediation for Docker host \"web\"",
        }
    }
}

/// A service that is down, its incident and its alert, and the cluster or Docker host it runs on,
/// with an agent that runs what it is handed.
pub(crate) struct Site {
    pub(crate) world: World,
    on: On,
    pub(crate) id: Uuid,
    monitor: Uuid,
    pub(crate) agent: FakeAgent,
}

/// What a model calls in its round: a tool, with a change and its rollback.
pub(crate) type Call<'a> = (&'static str, &'a str, Option<&'a str>);

/// A round as it is kept: its fix, its name, its mode and its status.
type Round = (Uuid, String, String, String);

impl Site {
    /// The site with its cluster or host set to `mode`, or none where the test has no PostgreSQL.
    async fn new(on: On, mode: &str) -> TestResult<Option<Self>> {
        Self::where_fails(on, mode, None).await
    }

    /// The same, where each command that contains `failing` fails.
    pub(crate) async fn where_fails(
        on: On,
        mode: &str,
        failing: Option<&'static str>,
    ) -> TestResult<Option<Self>> {
        let Some(world) = World::new().await? else {
            return Ok(None);
        };
        world.llm_provider().await?;
        let monitor = world.monitor_down().await?;
        let ((id, agent_id), column, agents) = match on {
            On::Cluster => {
                let posture = json!({
                    "inCluster": true, "allowWrites": true, "writeNamespaces": ["shop"]
                });
                (
                    seed_cluster(&world, "prod", mode, posture).await?,
                    "kubernetesClusterId",
                    "targetKubernetesAiAgentId",
                )
            }
            On::DockerHost => {
                let posture = json!({
                    "resourceType": "DockerHost", "reachable": true, "allowWrites": true
                });
                (
                    seed_docker_host(&world, "web", mode, posture).await?,
                    "dockerHostId",
                    "targetResourceAiAgentId",
                )
            }
        };
        for (record, own, record_id) in [
            ("Incident", "incidentId", world.incident_id),
            ("Alert", "alertId", world.alert_id),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{record}{}" ("{own}", "{column}") VALUES ($1, $2)"#,
                on.table()
            )))
            .bind(record_id)
            .bind(id)
            .execute(&world.pool)
            .await?;
        }
        let (pool, project) = (world.pool.clone(), world.project_id);
        let agent = FakeAgent::spawn(pool, project, agents, agent_id, failing);
        Ok(Some(Self {
            world,
            on,
            id,
            monitor,
            agent,
        }))
    }

    async fn set_mode(&self, mode: &str) -> TestResult {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{}" SET "aiRemediationMode" = $2 WHERE "_id" = $1"#,
            self.on.table()
        )))
        .bind(self.id)
        .bind(mode)
        .execute(&self.world.pool)
        .await?;
        Ok(())
    }

    /// The round the project's rules start for the incident: its fix.
    pub(crate) async fn round_for_the_incident(&self) -> TestResult<Uuid> {
        let world = &self.world;
        let made =
            evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
        match made.suggestion_ids[..] {
            [fix] => Ok(fix),
            _ => Err(format!("one round was expected: {made:?}").into()),
        }
    }

    /// The one they start for the alert.
    async fn round_for_the_alert(&self) -> TestResult<Uuid> {
        let world = &self.world;
        let made = evaluate_rules_for_alert(&world.pool, world.project_id, world.alert_id).await?;
        match made.suggestion_ids[..] {
            [fix] => Ok(fix),
            _ => Err(format!("one round was expected: {made:?}").into()),
        }
    }

    /// Works the round `fix`, whose model calls each of `tools` with `command`: the fix after it.
    async fn work(&self, fix: Uuid, tools: &[&'static str], command: &str) -> TestResult<Value> {
        let calls: Vec<Call<'_>> = tools.iter().map(|&tool| (tool, command, None)).collect();
        self.work_through(fix, &calls, "The service was restarted.")
            .await?;
        self.world.fix(fix).await
    }

    /// Works the round `fix`, whose model makes each of `calls` and then writes `text`: the
    /// model, which knows what it was told.
    pub(crate) async fn work_through(
        &self,
        fix: Uuid,
        calls: &[Call<'_>],
        text: &str,
    ) -> TestResult<Arc<ScriptedModel>> {
        let mut answers: Vec<Answer> = calls
            .iter()
            .map(|&(tool, command, rollback)| {
                let step = self.step(command, rollback);
                let arguments = if tool == PROPOSE {
                    json!({ "commands": [step] })
                } else {
                    step
                };
                Answer::Tool(tool, arguments)
            })
            .collect();
        answers.push(Answer::Text(text.to_string()));
        let model = ScriptedModel::answering(answers);
        let run = self.world.run_of(fix).await?;
        self.world.work(run, &model).await?;
        Ok(model)
    }

    /// The change `command` of the site, as a model asks for it.
    fn step(&self, command: &str, rollback: Option<&str>) -> Value {
        let mut step = json!({
            "command": command,
            "rationale": "The service hangs",
            "expectedEffect": "The service answers again"
        });
        match self.on {
            On::Cluster => {
                step["stepType"] = json!("Kubectl");
                step["kubernetesClusterId"] = json!(self.id.to_string());
            }
            On::DockerHost => {
                step["stepType"] = json!("ResourceCommand");
                step["resourceType"] = json!("DockerHost");
                step["resourceId"] = json!(self.id.to_string());
            }
        }
        if let Some(rollback) = rollback {
            step["rollbackCommand"] = json!(rollback);
        }
        step
    }

    /// Somebody approved the plan of the round `fix`, and it ran.
    async fn approved_and_ran(&self, fix: Uuid) -> TestResult {
        let ran = json!({ "status": "Succeeded", "exitCode": 0, "output": "ok" });
        let approved = sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion"
                  SET "status" = 'Approved', "verificationStatus" = 'Pending',
                      "verificationDeadlineAt" = now() + interval '15 minutes',
                      "commandPlan" = jsonb_set(
                          "commandPlan" || '{"executionStatus": "Completed"}'::jsonb,
                          '{commands,0,execution}', $2)
                WHERE "_id" = $1 AND "status" = 'Suggested'"#,
        )
        .bind(fix)
        .bind(ran)
        .execute(&self.world.pool)
        .await?;
        assert_eq!(approved.rows_affected(), 1, "the round proposed a plan");
        Ok(())
    }

    /// Looks at the fixes that ran, `minutes` from now.
    async fn verify_in(&self, minutes: i64) -> TestResult<VerificationReport> {
        let now = Utc::now() + Duration::minutes(minutes);
        Ok(verify_remediations(&self.world.services, now, &|| true).await?)
    }

    /// The incident's rounds, the first first.
    async fn rounds(&self) -> TestResult<Vec<Round>> {
        Ok(sqlx::query_as(
            r#"SELECT "_id", "ruleNameSnapshot", "executionMode", "status"
                 FROM "AutoRemediationSuggestion"
                WHERE "incidentId" = $1 ORDER BY "createdAt""#,
        )
        .bind(self.world.incident_id)
        .fetch_all(&self.world.pool)
        .await?)
    }

    /// The second round, after a first that ran on its own and did not help.
    async fn round_after_a_failure(&self) -> TestResult<Uuid> {
        let first = self.round_for_the_incident().await?;
        let fix = self.work(first, &[EXECUTE], self.on.changes().0).await?;
        assert_eq!(fix["status"], json!("AutoExecuted"), "{fix}");
        self.round_after_the_first_failed().await
    }

    /// The second round, once the service is still down when the window of the first one ends.
    pub(crate) async fn round_after_the_first_failed(&self) -> TestResult<Uuid> {
        assert_eq!(self.verify_in(16).await?.failed, 1);
        let rounds = self.rounds().await?;
        let [(_, first_name, ..), (second, second_name, ..)] = &rounds[..] else {
            return Err(format!("two rounds were expected: {rounds:?}").into());
        };
        assert_eq!(first_name, self.on.round_name());
        assert_eq!(second_name, &format!("{} (round 2)", self.on.round_name()));
        Ok(*second)
    }

    /// What the incident's feed says last of a round.
    pub(crate) async fn last_said(&self, about: &str) -> TestResult<String> {
        let feed = self.world.incident_feed().await?;
        let said = feed
            .into_iter()
            .rev()
            .map(|entry| entry.markdown)
            .find(|markdown| markdown.contains(about));
        Ok(said.ok_or(format!("the feed says nothing of {about}"))?)
    }
}

/// How a record is resolved once the fix of a round named `name` helped.
fn resolved_by(name: &str) -> Vec<(String, Option<String>)> {
    vec![(
        "Resolved".to_string(),
        Some(format!("Auto-resolved by auto-remediation: the AI command remediation (rule \"{name}\") completed and the monitor(s) recovered within the verification window.")),
    )]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_nobody_was_asked_about_resolves_its_record_once_its_fix_helped() -> TestResult {
    for on in BOTH {
        for mode in ["Automatic", "BypassApproval"] {
            let site = ou_testkit::or_skip!(Site::new(on, mode).await?);
            let world = &site.world;
            let fix = site.round_for_the_incident().await?;
            let ran = site.work(fix, &[EXECUTE], on.changes().0).await?;
            assert_eq!(ran["status"], json!("AutoExecuted"), "{on:?} {mode}: {ran}");
            // The service is not back yet.
            assert_eq!(site.verify_in(1).await?.waiting, 1);
            assert_eq!(world.incident_states().await?, []);

            world.bring_up(site.monitor).await?;
            assert_eq!(site.verify_in(2).await?.verified, 1);
            let resolved = resolved_by(on.round_name());
            assert_eq!(world.incident_states().await?, resolved, "{on:?} {mode}");

            let fix = site.round_for_the_alert().await?;
            let ran = site.work(fix, &[EXECUTE], on.changes().0).await?;
            assert_eq!(ran["status"], json!("AutoExecuted"), "{on:?} {mode}: {ran}");
            assert_eq!(world.alert_states().await?, []);
            assert_eq!(site.verify_in(1).await?.verified, 1);
            assert_eq!(world.alert_states().await?, resolved, "{on:?} {mode}");
        }
    }
    Ok(())
}

/// What makes a round ask before it changes anything.
#[derive(Debug, Clone, Copy)]
enum AskedBy {
    Mode,
    Rule,
    HourlyLimit,
    AnotherRound,
}

/// A round of another incident on the site's cluster, that runs on its own.
async fn another_round(site: &Site, status: &str, verification: Option<&str>) -> TestResult {
    let world = &site.world;
    let incident = seed_second_incident(world, "Search is down").await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
               "kubernetesClusterId", "status", "executionMode", "suggestionType",
               "verificationStatus")
           VALUES (1, $1, $2, $3, $4, 'FullAuto', 'CommandPlan', $5)"#,
    )
    .bind(world.project_id)
    .bind(incident)
    .bind(site.id)
    .bind(status)
    .bind(verification)
    .execute(&world.pool)
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_somebody_approved_leaves_its_incident_open_whatever_made_it_ask() -> TestResult {
    for (asked_by, why) in [
        (AskedBy::Mode, "Nothing runs until you approve the plan"),
        (
            AskedBy::Rule,
            "This round asks first because AI rule \"Ask us\" asks before fixing",
        ),
        (
            AskedBy::HourlyLimit,
            "This round asks first because this cluster already had 3 unattended AI fix",
        ),
        (
            AskedBy::AnotherRound,
            "This round asks first because another OneUptime AI round on this cluster is already running",
        ),
    ] {
        let mode = match asked_by {
            AskedBy::Mode => "RequireApproval",
            AskedBy::Rule | AskedBy::HourlyLimit | AskedBy::AnotherRound => "Automatic",
        };
        let site = ou_testkit::or_skip!(Site::new(On::Cluster, mode).await?);
        let world = &site.world;
        match asked_by {
            AskedBy::Mode => {}
            AskedBy::Rule => {
                world.ai_rule("Incident", "Ask us").await?;
            }
            AskedBy::HourlyLimit => {
                for _ in 0..MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
                    another_round(&site, "AutoExecuted", Some("Verified")).await?;
                }
            }
            AskedBy::AnotherRound => another_round(&site, "Planning", None).await?,
        }
        let fix = site.round_for_the_incident().await?;
        let said = site.last_said("OneUptime AI is composing a kubectl fix").await?;
        assert!(said.contains(why), "{asked_by:?}: {said}");

        let proposed = site.work(fix, &[PROPOSE], site.on.changes().0).await?;
        assert_eq!(proposed["status"], json!("Suggested"), "{asked_by:?}: {proposed}");
        site.approved_and_ran(fix).await?;
        world.bring_up(site.monitor).await?;
        assert_eq!(site.verify_in(1).await?.verified, 1, "{asked_by:?}");
        assert_eq!(world.incident_states().await?, [], "{asked_by:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_that_became_a_proposal_leaves_its_incident_open() -> TestResult {
    for on in BOTH {
        // Its target was set to ask before it began, or it found nothing but a riskier change.
        for is_set_to_ask in [true, false] {
            let site = ou_testkit::or_skip!(Site::new(on, "Automatic").await?);
            let fix = site.round_for_the_incident().await?;
            let made = site.world.fix(fix).await?;
            assert_eq!(made["autoResolveOnRecovery"], json!(true), "{made}");
            let (safe, riskier) = on.changes();
            let proposed = if is_set_to_ask {
                site.set_mode("RequireApproval").await?;
                site.work(fix, &[PROPOSE], safe).await?
            } else {
                site.work(fix, &[EXECUTE], riskier).await?
            };
            assert_eq!(proposed["status"], json!("Suggested"), "{on:?}: {proposed}");
            assert_eq!(proposed["executionMode"], json!("Suggest"));

            site.approved_and_ran(fix).await?;
            site.world.bring_up(site.monitor).await?;
            assert_eq!(site.verify_in(1).await?.verified, 1);
            assert_eq!(site.world.incident_states().await?, [], "{on:?}");
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_a_target_set_to_automatic_the_second_round_asks_first() -> TestResult {
    for on in BOTH {
        let site = ou_testkit::or_skip!(Site::new(on, "Automatic").await?);
        let second = site.round_after_a_failure().await?;
        let said = site.last_said("(round 2)").await?;
        assert!(
            said.contains("the previous fix did not recover the service. This round asks first: nothing runs until you approve the new plan"),
            "{on:?}: {said}"
        );

        let change = on.changes().0;
        let changes = || {
            let ran = site.agent.ran_scripts();
            ran.iter().filter(|script| *script == change).count()
        };
        assert_eq!(changes(), 1, "{on:?}: the first round's");
        let proposed = site.work(second, &[EXECUTE, PROPOSE], change).await?;
        assert_eq!(proposed["status"], json!("Suggested"), "{on:?}: {proposed}");
        assert_eq!(proposed["executionMode"], json!("Suggest"));
        assert_eq!(proposed["autoResolveOnRecovery"], json!(false));
        assert_eq!(changes(), 1, "{on:?}: nothing ran without an approval");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn under_bypass_approval_the_second_round_runs_on_its_own_too() -> TestResult {
    for on in BOTH {
        let site = ou_testkit::or_skip!(Site::new(on, "BypassApproval").await?);
        let second = site.round_after_a_failure().await?;
        let ran = site.work(second, &[EXECUTE], on.changes().0).await?;
        assert_eq!(ran["status"], json!("AutoExecuted"), "{on:?}: {ran}");

        site.world.bring_up(site.monitor).await?;
        assert_eq!(site.verify_in(1).await?.verified, 1);
        assert_eq!(
            site.world.incident_states().await?,
            resolved_by(&format!("{} (round 2)", on.round_name())),
            "{on:?}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_round_asks_when_its_target_was_set_to_automatic_before_it_began() -> TestResult {
    for on in BOTH {
        let site = ou_testkit::or_skip!(Site::new(on, "BypassApproval").await?);
        let second = site.round_after_a_failure().await?;
        assert_eq!(
            site.world.fix(second).await?["executionMode"],
            json!("FullAuto")
        );

        site.set_mode("Automatic").await?;
        let proposed = site.work(second, &[PROPOSE], on.changes().0).await?;
        assert_eq!(proposed["status"], json!("Suggested"), "{on:?}: {proposed}");
        assert_eq!(proposed["autoResolveOnRecovery"], json!(false));
        let said = site.last_said("switched this round").await?;
        assert!(
            said.contains("is now set to Automatic, which asks for approval of every follow"),
            "{on:?}: {said}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_second_round_goes_to_the_llm_provider_of_the_first() -> TestResult {
    for on in BOTH {
        let site = ou_testkit::or_skip!(Site::new(on, "Automatic").await?);
        let world = &site.world;
        // A provider that is not the project's default, picked by the rule.
        let picked: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "LlmProvider" (version, name, slug, "llmType", "modelName", "projectId",
                   "isGlobalLlm", "isDefault")
               VALUES (1, 'For fixes', 'for-fixes', 'OpenAI', 'gpt-fixes', $1, FALSE, FALSE)
               RETURNING "_id""#,
        )
        .bind(world.project_id)
        .fetch_one(&world.pool)
        .await?;
        let rule = world.picking_rule("Fix it", "FullAuto", &[]).await?;
        sqlx::query(r#"UPDATE "AutoRemediationRule" SET "llmProviderId" = $2 WHERE "_id" = $1"#)
            .bind(rule)
            .bind(picked)
            .execute(&world.pool)
            .await?;

        site.round_after_a_failure().await?;
        let providers: Vec<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT r."llmProviderId" FROM "AutoRemediationSuggestion" s
               INNER JOIN "AIRun" r ON r."_id" = s."aiRunId"
               WHERE s."incidentId" = $1 ORDER BY s."createdAt""#,
        )
        .bind(world.incident_id)
        .fetch_all(&world.pool)
        .await?;
        assert_eq!(providers, [Some(picked), Some(picked)], "{on:?}");
    }
    Ok(())
}

const SERVERS: [&str; 2] = ["kagent", "ledger"];
const NOTES: &str = "Checkout runs in the namespace shop.";

/// What a round is given beside OneUptime's own data: the code repositories and the MCP servers
/// that it is told of, and the AI rules whose notes it reads.
type Given = (Vec<&'static str>, Vec<&'static str>, Vec<String>);

impl Site {
    /// Works the round `fix`, whose model asks for the code repositories and makes a safe change:
    /// what it was given.
    async fn given_to(&self, fix: Uuid) -> TestResult<Given> {
        let model = ScriptedModel::answering(vec![
            Answer::Tool("list_code_repositories", json!({})),
            Answer::Tool(EXECUTE, self.step(self.on.changes().0, None)),
            Answer::Text("The service was restarted.".to_string()),
        ]);
        let (world, run) = (&self.world, self.world.run_of(fix).await?);
        world
            .work_reaching(run, &model, Some(world.mcp_access()))
            .await?;
        let (instructions, _) = model.first_prompt();
        let listed = model.tool_answers().into_iter().next().unwrap_or_default();
        // The run's activity keeps the notes it read, word for word.
        let read: Vec<Value> = sqlx::query_scalar(
            r#"SELECT part FROM "AIRunEvent",
                      jsonb_array_elements("resultSummary"::jsonb->'aiContext'->'parts') part
                WHERE "aiRunId" = $1"#,
        )
        .bind(run)
        .fetch_all(&world.pool)
        .await?;
        let mut rules = Vec::new();
        for part in read {
            let [rule, text] =
                ["ruleName", "text"].map(|key| part[key].as_str().unwrap_or_default());
            assert!(instructions.contains(text), "no {text:?} in {instructions}");
            rules.push(rule.to_string());
        }
        let is_offered = |server: &&str| instructions.contains(&format!("\n- {server}\n"));
        Ok((
            REPOSITORIES
                .into_iter()
                .filter(|name| listed.contains(name))
                .collect(),
            SERVERS.into_iter().filter(is_offered).collect(),
            rules,
        ))
    }
}

/// A round is no single rule's: it uses what the rules name together that let it start, and so
/// does the round after it (#20548). Where no rule is set up, it may use everything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_round_uses_only_what_the_rules_that_let_it_start_name() -> TestResult {
    for on in BOTH {
        let site = ou_testkit::or_skip!(Site::new(on, "BypassApproval").await?);
        let world = &site.world;
        let fake = FakeServer::start().await?;
        let mut servers = Vec::new();
        // The second one keeps the name each is made with, which a project has only once.
        for name in SERVERS.into_iter().rev() {
            let server = world.mcp_server(&fake).await?;
            // No tool of theirs may change anything, so no fix goes through them.
            sqlx::query(
                r#"UPDATE "ExternalMcpServer" SET name = $2, tools = '[]' WHERE "_id" = $1"#,
            )
            .bind(server)
            .bind(name)
            .execute(&world.pool)
            .await?;
            servers.push(server);
        }
        let rule = world.mcp_rule("FullAuto", &servers[1..]).await?;
        sqlx::query(r#"UPDATE "AutoRemediationRule" SET "aiContext" = $2 WHERE "_id" = $1"#)
            .bind(rule)
            .bind(NOTES)
            .execute(&world.pool)
            .await?;
        world.code_repositories(Some(rule)).await?;

        let named = (
            REPOSITORIES[..1].to_vec(),
            SERVERS[..1].to_vec(),
            vec!["Fix checkout".to_string()],
        );
        let first = site.round_for_the_incident().await?;
        assert_eq!(site.given_to(first).await?, named, "{on:?}");
        let second = site.round_after_the_first_failed().await?;
        assert_eq!(site.given_to(second).await?, named, "{on:?}, round 2");

        // The rule is about incidents.
        let of_the_alert = site.round_for_the_alert().await?;
        let everything = (REPOSITORIES.to_vec(), SERVERS.to_vec(), Vec::new());
        assert_eq!(site.given_to(of_the_alert).await?, everything, "{on:?}");
    }
    Ok(())
}

/// "Ask before fixing" is said of every fix, so the round after one that did not help asks too,
/// whatever its target's mode (#20570).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_round_asks_where_an_ai_rule_asks_before_fixing() -> TestResult {
    for on in BOTH {
        let site = ou_testkit::or_skip!(Site::new(on, "BypassApproval").await?);
        site.world.mcp_rule("Suggest", &[]).await?;
        let first = site.round_for_the_incident().await?;
        let change = on.changes().0;
        let proposed = site.work(first, &[EXECUTE, PROPOSE], change).await?;
        assert_eq!(proposed["status"], json!("Suggested"), "{on:?}: {proposed}");
        site.approved_and_ran(first).await?;

        let second = site.round_after_the_first_failed().await?;
        let said = site.last_said("(round 2)").await?;
        assert!(
            said.contains("This round asks first because AI rule \"Fix checkout\" asks before fixing: nothing runs until you approve the plan"),
            "{on:?}: {said}"
        );
        let proposed = site.work(second, &[EXECUTE, PROPOSE], change).await?;
        assert_eq!(proposed["status"], json!("Suggested"), "{on:?}: {proposed}");
        assert_eq!(proposed["executionMode"], json!("Suggest"));
        let ran = site.agent.ran_scripts();
        assert!(
            !ran.iter().any(|script| script == change),
            "{on:?}: {ran:?}"
        );
    }
    Ok(())
}

/// Somebody had the rule fix nothing any more once its first fix ran (#20570).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_round_follows_once_no_ai_rule_fixes_the_incident() -> TestResult {
    for on in BOTH {
        let site = ou_testkit::or_skip!(Site::new(on, "BypassApproval").await?);
        let rule = site.world.mcp_rule("FullAuto", &[]).await?;
        let first = site.round_for_the_incident().await?;
        let ran = site.work(first, &[EXECUTE], on.changes().0).await?;
        assert_eq!(ran["status"], json!("AutoExecuted"), "{on:?}: {ran}");

        sqlx::query(r#"UPDATE "AutoRemediationRule" SET fixes = FALSE WHERE "_id" = $1"#)
            .bind(rule)
            .execute(&site.world.pool)
            .await?;
        assert_eq!(site.verify_in(16).await?.failed, 1);
        assert_eq!(site.rounds().await?.len(), 1, "{on:?}");
    }
    Ok(())
}
