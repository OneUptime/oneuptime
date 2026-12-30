use std::collections::HashSet;

use ou_code_host::allowance::NO_CODE_REPOSITORY;
use uuid::Uuid;

use super::*;
use crate::auto_remediation::suggestion::SuggestionType;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A project with an alert, two code repositories and two MCP servers.
struct Fixture {
    pool: PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    repositories: [Uuid; 2],
    servers: [Uuid; 2],
}

impl Fixture {
    async fn new(pool: &PgPool) -> TestResult<Self> {
        let made = |sql: &'static str, project_id: Uuid, name: &'static str| {
            let row = sqlx::query_scalar::<_, Uuid>(sql);
            row.bind(project_id).bind(name).fetch_one(pool)
        };
        let project_id = made(
            r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, $2, $1::text)
               RETURNING "_id""#,
            Uuid::new_v4(),
            "Acme",
        )
        .await?;
        let alert = r#"WITH state AS (
                   INSERT INTO "AlertState" (version, "projectId", name, color, "order")
                   VALUES (1, $1, 'Created', '#f00', 1) RETURNING "_id"),
               severity AS (
                   INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
                   VALUES (1, $1, 'High', 'high', '#f00', 1) RETURNING "_id")
               INSERT INTO "Alert" (version, "projectId", title, "currentAlertStateId",
                      "alertSeverityId", "isCreatedAutomatically")
               SELECT 1, $1, $2, state."_id", severity."_id", TRUE FROM state, severity
               RETURNING "_id""#;
        let alert_id = made(alert, project_id, "Checkout is down").await?;
        let repository = r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug,
                      "repositoryHostedAt", "organizationName", "repositoryName")
               VALUES (1, $1, $2, $2, 'GitHub', 'acme', $2) RETURNING "_id""#;
        let server = r#"INSERT INTO "ExternalMcpServer" (version, "projectId", name, url,
                      "authType", "isEnabled")
               VALUES (1, $1, $2, 'https://mcp.example.com', 'None', TRUE) RETURNING "_id""#;
        Ok(Self {
            pool: pool.clone(),
            project_id,
            alert_id,
            repositories: [
                made(repository, project_id, "checkout").await?,
                made(repository, project_id, "payroll").await?,
            ],
            servers: [
                made(server, project_id, "Tickets").await?,
                made(server, project_id, "Runbooks").await?,
            ],
        })
    }

    /// An AI rule about alerts that fixes them with OneUptime AI and has notes.
    async fn rule(&self, name: &str, title_pattern: Option<&str>) -> TestResult<Uuid> {
        let rule = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType",
                      "isEnabled", fixes, "remediationAction", "titlePattern", "aiContext")
               VALUES (1, $1, $2, 'Alert', TRUE, TRUE, 'OneUptimeAI', $3, 'Notes of ' || $2)
               RETURNING "_id""#,
        );
        let rule = rule.bind(self.project_id).bind(name).bind(title_pattern);
        Ok(rule.fetch_one(&self.pool).await?)
    }

    /// Has the rule name the repository and the server at `at`.
    async fn names(&self, rule: Uuid, at: usize) -> TestResult {
        for (sql, named) in [
            (
                r#"INSERT INTO "AutoRemediationRuleCodeRepository"
                          ("autoRemediationRuleId", "codeRepositoryId") VALUES ($1, $2)"#,
                self.repositories[at],
            ),
            (
                r#"INSERT INTO "AutoRemediationRuleExternalMcpServer"
                          ("autoRemediationRuleId", "externalMcpServerId") VALUES ($1, $2)"#,
                self.servers[at],
            ),
        ] {
            let written = sqlx::query(sql).bind(rule).bind(named);
            written.execute(&self.pool).await?;
        }
        Ok(())
    }

    async fn set(&self, rule: Uuid, assignment: &str) -> TestResult {
        let sql = format!(r#"UPDATE "AutoRemediationRule" SET {assignment} WHERE "_id" = $1"#);
        let written = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(rule);
        written.execute(&self.pool).await?;
        Ok(())
    }

    /// What a fix of the alert may use that `rule` made, or, without one, that the matching rules
    /// let start.
    async fn allowed(&self, rule: Option<Uuid>) -> FixAllowance {
        FixAllowance::of(&self.pool, &self.fix(rule)).await
    }

    fn fix(&self, rule: Option<Uuid>) -> Suggestion {
        Suggestion {
            id: Uuid::new_v4(),
            project_id: self.project_id,
            incident_id: None,
            alert_id: Some(self.alert_id),
            ai_run_id: None,
            auto_remediation_rule_id: rule,
            rule_name_snapshot: None,
            suggestion_type: SuggestionType::CommandPlan,
            command_plan: None,
            mcp_tool_call_plan: None,
            verification_window_minutes: None,
            resource_type: None,
            resource_id: None,
            kubernetes_cluster_id: rule.is_none().then(Uuid::new_v4),
            created_at: None,
            updated_at: None,
            approved_at: None,
            runbook_id: None,
            runbook_name_snapshot: None,
            runbook_execution_id: None,
            runbook_track_record: None,
            verification_deadline_at: None,
            verification_note: None,
            auto_resolve_on_recovery: false,
        }
    }

    /// The repositories and servers at `at`, and no others, with the notes of `rules`.
    fn only(&self, at: &[usize], rules: &[(Uuid, &str)]) -> FixAllowance {
        let mut repositories: Vec<Uuid> = at.iter().map(|at| self.repositories[*at]).collect();
        repositories.sort_unstable();
        FixAllowance {
            code_repositories: CodeRepositoryAllowance {
                is_every_repository: false,
                repository_ids: repositories.iter().map(ToString::to_string).collect(),
            },
            mcp_servers: McpServerAllowance::Only(at.iter().map(|at| self.servers[*at]).collect()),
            ai_context_rules: notes(rules),
        }
    }
}

fn notes(rules: &[(Uuid, &str)]) -> Vec<AiContextRule> {
    let of = |(id, name): &(Uuid, &str)| AiContextRule {
        id: *id,
        name: (*name).to_string(),
        ai_context: format!("Notes of {name}"),
    };
    rules.iter().map(of).collect()
}

/// The repositories in one order, as what several rules name comes in the rules' own.
fn sorted(mut allowed: FixAllowance) -> FixAllowance {
    allowed.code_repositories.repository_ids.sort_unstable();
    allowed
}

fn nothing() -> FixAllowance {
    FixAllowance {
        code_repositories: NO_CODE_REPOSITORY,
        mcp_servers: McpServerAllowance::Only(HashSet::new()),
        ai_context_rules: Vec::new(),
    }
}

#[tokio::test]
async fn a_fix_that_no_single_rule_made_keeps_to_the_matching_rules_together() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = Fixture::new(&pool).await?;

    // Without a rule, everything.
    assert_eq!(world.allowed(None).await, FixAllowance::everything());

    // One that names some.
    let shop = world.rule("Shop", Some("checkout")).await?;
    world.names(shop, 0).await?;
    let of_shop = world.only(&[0], &[(shop, "Shop")]);
    assert_eq!(world.allowed(None).await, of_shop);

    // Rules that do not match, are off, do not fix, or do not leave the fix to OneUptime AI.
    let mut others = Vec::new();
    for (name, pattern, assignment) in [
        ("Payroll", Some("payroll"), "version = 2"),
        ("Off", None, r#""isEnabled" = FALSE"#),
        ("Investigates", None, "fixes = FALSE, investigates = TRUE"),
        ("Runbooks", None, r#""remediationAction" = 'Runbooks'"#),
        ("Commands", None, r#""aiComposesCommands" = TRUE"#),
        ("Picks", None, r#""aiSelectsRunbook" = TRUE"#),
    ] {
        let rule = world.rule(name, pattern).await?;
        world.set(rule, assignment).await?;
        others.push(rule);
    }
    assert_eq!(world.allowed(None).await, of_shop);

    // Two rules, in the order of their names.
    let everywhere = world.rule("Everywhere", None).await?;
    world.names(everywhere, 1).await?;
    let both = [(everywhere, "Everywhere"), (shop, "Shop")];
    assert_eq!(
        sorted(world.allowed(None).await),
        world.only(&[0, 1], &both)
    );

    // One of them names none.
    for table in ["CodeRepository", "ExternalMcpServer"] {
        let sql = format!(
            r#"DELETE FROM "AutoRemediationRule{table}" WHERE "autoRemediationRuleId" = $1"#
        );
        let cleared = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(everywhere);
        cleared.execute(&pool).await?;
    }
    let everything = FixAllowance {
        ai_context_rules: notes(&both),
        ..FixAllowance::everything()
    };
    assert_eq!(world.allowed(None).await, everything);

    // Rules are set up, and none of them lets a fix start any more.
    for rule in [shop, everywhere] {
        world.set(rule, r#""isEnabled" = FALSE"#).await?;
    }
    assert_eq!(world.allowed(None).await, nothing());
    for rule in others {
        world.set(rule, r#""isEnabled" = FALSE"#).await?;
    }
    assert_eq!(world.allowed(None).await, FixAllowance::everything());

    // A fix of no incident or alert is no rule's; one of an alert that is gone may use nothing.
    world.set(shop, r#""isEnabled" = TRUE"#).await?;
    let mut fix = world.fix(None);
    fix.alert_id = None;
    assert_eq!(
        FixAllowance::of(&pool, &fix).await,
        FixAllowance::everything()
    );
    fix.alert_id = Some(Uuid::new_v4());
    assert_eq!(FixAllowance::of(&pool, &fix).await, nothing());

    // Rules that cannot be read may have kept something out.
    sqlx::query(r#"ALTER TABLE "AutoRemediationRule" RENAME TO "RulesElsewhere""#)
        .execute(&pool)
        .await?;
    assert_eq!(world.allowed(None).await, nothing());
    Ok(())
}

#[tokio::test]
async fn a_fix_that_a_rule_made_keeps_to_that_rule() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = Fixture::new(&pool).await?;
    let rule = world.rule("Shop", None).await?;
    let other = world.rule("Everywhere", None).await?;
    world.names(other, 1).await?;

    let everything = FixAllowance {
        ai_context_rules: notes(&[(rule, "Shop")]),
        ..FixAllowance::everything()
    };
    assert_eq!(world.allowed(Some(rule)).await, everything);
    world.names(rule, 0).await?;
    let named = world.only(&[0], &[(rule, "Shop")]);
    assert_eq!(world.allowed(Some(rule)).await, named);
    // What it was made with holds while its rule is off.
    world.set(rule, r#""isEnabled" = FALSE"#).await?;
    assert_eq!(world.allowed(Some(rule)).await, named);

    // A rule that is not there might have kept something out: another project's, one that was
    // deleted, and one that cannot be read.
    let mut elsewhere = world.fix(Some(rule));
    elsewhere.project_id = Uuid::new_v4();
    assert_eq!(FixAllowance::of(&pool, &elsewhere).await, nothing());
    world.set(rule, r#""deletedAt" = now()"#).await?;
    assert_eq!(world.allowed(Some(rule)).await, nothing());
    sqlx::query(r#"ALTER TABLE "AutoRemediationRule" RENAME TO "RulesElsewhere""#)
        .execute(&pool)
        .await?;
    assert_eq!(world.allowed(Some(other)).await, nothing());
    Ok(())
}
