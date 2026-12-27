//! An AI rule says something OneUptime AI can follow, on every write: it does something, waits a
//! time it can wait, matches on its own signal, runs on a Runner the project set up, and never
//! changes production without a person (Node's `AutoRemediationRuleService`).

use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps, ListChange, ListChanges, UpdateBy};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::support::{refusal, TestResult, World};

const RULE: &str = "AutoRemediationRule";
const POSTMORTEM_RULE: &str = "AIPostmortemRule";

/// `base` with `more` written over it.
fn with(mut base: Value, more: &Value) -> Value {
    for (key, value) in more.as_object().into_iter().flatten() {
        base[key] = value.clone();
    }
    base
}

fn rule(signal: &str) -> Value {
    json!({"name": Uuid::new_v4(), "triggerEntityType": signal})
}

/// One condition of a rule, on `field`.
fn on(field: &str, operator: &str, value: &Value) -> Value {
    let filter = json!({"field": field, "operator": operator, "value": value});
    json!({"schemaVersion": 1, "filterCondition": "All", "filters": [filter]})
}

impl World {
    async fn add_ai_rule(&self, signal: &str, says: Value) -> TestResult<Uuid> {
        let rule = with(rule(signal), &says);
        let rule = with(rule, &json!({"projectId": self.project}));
        Ok(self.create(RULE, rule, &self.as_owner()).await?)
    }

    async fn add_runner(&self, name: &str, more: Value) -> TestResult<Uuid> {
        let slug = Uuid::new_v4().to_string();
        let runner = json!({"name": name, "slug": slug, "key": slug});
        self.insert("Runner", with(runner, &more)).await
    }

    /// Whether OneUptime AI's commands run on each of these Runners.
    async fn runs_ai_commands(&self, runners: &[Uuid]) -> TestResult<Vec<Value>> {
        self.stored("Runner", "canRunAiCommands", runners).await
    }

    /// Adds templates to the list of a postmortem rule and takes others off it, by their ids.
    async fn change_templates(
        &self,
        rule: Uuid,
        add: &[Uuid],
        remove: &[Uuid],
    ) -> Result<u64, DbError> {
        let table = find_table(POSTMORTEM_RULE)
            .ok_or_else(|| DbError::Database("there are no postmortem rules".to_string()))?;
        let mut update_by = UpdateBy::by_id(rule, Map::new(), self.as_owner());
        let change = ListChange {
            add: add.to_vec(),
            remove: remove.to_vec(),
        };
        let list = "postmortemTemplates".to_string();
        update_by.list_changes = Some(ListChanges::from([(list, change)]));
        self.svc.update_by(table, update_by).await
    }

    /// The templates a postmortem rule names, by their names.
    async fn templates_of(&self, rule: Uuid) -> TestResult<Vec<Uuid>> {
        let templates = sqlx::query_scalar(
            r#"SELECT t."_id" FROM "AIPostmortemRuleIncidentPostmortemTemplate" named
                 JOIN "IncidentPostmortemTemplate" t ON t."_id" = named."incidentPostmortemTemplateId"
                WHERE named."aiPostmortemRuleId" = $1 ORDER BY t."templateName""#,
        );
        Ok(templates.bind(rule).fetch_all(&self.pool).await?)
    }
}

/// A rule that names no Fix With is fixed by OneUptime AI, but for one that only names runbooks:
/// clients written before rules had one mean to run these.
#[tokio::test]
async fn a_new_rule_fixes_with_what_its_client_meant() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let runbook = json!({"name": "Restart", "slug": "restart"});
    let runbooks = json!([{"_id": world.insert("Runbook", runbook).await?}]);
    let unknown = "Fix With must be one of: OneUptimeAI, Runbooks.";
    for (says, fixes_with) in [
        (json!({}), "OneUptimeAI"),
        (json!({"remediationAction": ""}), "OneUptimeAI"),
        (json!({"remediationAction": "Runbooks"}), "Runbooks"),
        (json!({"runbooks": []}), "OneUptimeAI"),
        (json!({"runbooks": runbooks}), "Runbooks"),
        (
            json!({"runbooks": runbooks, "aiSelectsRunbook": true}),
            "OneUptimeAI",
        ),
        (
            json!({"runbooks": runbooks, "aiComposesCommands": true}),
            "OneUptimeAI",
        ),
        (
            json!({"runbooks": runbooks, "remediationAction": "OneUptimeAI"}),
            "OneUptimeAI",
        ),
    ] {
        let id = world.add_ai_rule("Incident", says.clone()).await?;
        let stored = world.stored(RULE, "remediationAction", &[id]).await?;
        assert_eq!(stored, [json!(fixes_with)], "{says}");
        for cleared in [json!(null), json!(""), json!("Investigate")] {
            let cleared = json!({"remediationAction": cleared});
            let update = world.update(RULE, &[id], cleared, &world.as_owner()).await;
            assert_eq!(refusal(update), unknown);
        }
    }
    let investigate = with(
        rule("Alert"),
        &json!({"remediationAction": "Investigate", "projectId": world.project}),
    );
    let created = world.create(RULE, investigate, &world.as_owner()).await;
    assert_eq!(refusal(created), unknown);
    Ok(())
}

/// What a rule cannot say is refused in the same words when it is created and when it is changed.
#[tokio::test]
async fn a_rule_says_nothing_it_cannot_do() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let nothing =
        "An AI rule must investigate what it matches, fix it, or both. Turn investigating or fixing on.";
    let whole = "Only If Open After (Minutes) must be a whole number of minutes. Leave it empty to investigate right away.";
    let services = "Services can only be used by profile AI rules, trace AI rules, exception AI rules, log AI rules, metric AI rules or Data Security AI rules.";
    let severities = json!([Uuid::new_v4()]);
    let production = json!(["Production"]);
    let unattended = "A rule that acts without asking must cover non-production resources: OneUptime AI never changes production, or a resource whose environment is not known, without a person.";
    let clouds = "Cloud Saving: Clouds must be a list of: aws, gcp, azure.";
    let unread = "An AI rule for savings cannot have an AI context: OneUptime AI asks no model about a saving, so nothing would read it.";
    for (signal, says, refused) in [
        // What it does, and when.
        ("Incident", json!({"fixes": false, "investigates": false}), nothing),
        ("Alert", json!({"fixes": null}), "Fixes must be true or false."),
        ("Incident", json!({"onlyIfOpenAfterMinutes": 1441}), "Only If Open After (Minutes) can be at most 1440 minutes (a day)."),
        ("Incident", json!({"onlyIfOpenAfterMinutes": -1}), "Only If Open After (Minutes) cannot be negative. Leave it empty to investigate right away."),
        ("Incident", json!({"onlyIfOpenAfterMinutes": 1.5}), whole),
        ("Incident", json!({"onlyIfOpenAfterMinutes": "soon"}), whole),
        ("Trace", json!({"aiContext": 5}), "The AI context must be text."),
        ("Trace", json!({"aiContext": "é".repeat(5_001)}), "An AI rule's AI context can hold at most 5,000 characters. This one has 5,001."),
        // Another signal's conditions, which are never true.
        ("Alert", json!({"criteria": on("incidentSeverities", "HasAnyOf", &severities)}), "Incident Severities can only be used by incident AI rules."),
        ("Log", json!({"titlePattern": "database"}), "Title Pattern can only be used by incident AI rules or alert AI rules."),
        ("Incident", json!({"serviceNamePattern": "(?!)", "criteria": on("services", "HasAnyOf", &severities)}), services),
        // Data Security.
        ("Incident", json!({"dataSecurityFix": "Suggest"}), "Data Security: Fix can only be used by Data Security AI rules."),
        ("DataSecurityIssue", json!({"dataSecurityAnalyze": "Suggest"}), "Data Security: Analyze must be one of Off, WithoutAsking."),
        ("DataSecurityIssue", json!({"dataSecurityChecks": ["no-such-check"]}), "Data Security Checks can only hold the ids of Data Security's checks; \"no-such-check\" is not one of them."),
        ("DataSecurityIssue", json!({"dataSecuritySeverities": ["Severe"]}), "Data Security Severities can only hold Critical, High, Medium or Low; \"Severe\" is not one of them."),
        // Savings.
        ("Metric", json!({"cloudSavingMonthlyLimit": 5}), "The Cloud Saving settings can only be used by AI rules for savings."),
        ("CloudSaving", json!({"cloudSavingAutonomy": "Always"}), "Cloud Saving: Autonomy must be one of Off, Suggest, WithoutAsking."),
        ("CloudSaving", json!({"cloudSavingMonthlyLimit": 10_000_001}), "Cloud Saving: Monthly Limit must be a number from 0 to 10000000."),
        ("CloudSaving", json!({"cloudSavingProviders": ["oracle"]}), clouds),
        ("CloudSaving", json!({"criteria": on("cloudSavingProviders", "HasAnyOf", &json!(["oracle"]))}), clouds),
        ("CloudSaving", json!({"cloudSavingAutonomy": "WithoutAsking", "cloudSavingEnvironments": production}), unattended),
        ("CloudSaving", json!({"cloudSavingAutonomy": "WithoutAsking", "criteria": on("cloudSavingEnvironments", "HasAnyOf", &production)}), unattended),
        ("CloudSaving", json!({"aiContext": "The nightly batch needs them."}), unread),
    ] {
        let new = with(rule(signal), &with(says.clone(), &json!({"projectId": world.project})));
        assert_eq!(refusal(world.create(RULE, new, &owner).await), refused);
        let id = world.add_ai_rule(signal, json!({"fixes": true})).await?;
        assert_eq!(refusal(world.update(RULE, &[id], says, &owner).await), refused);
    }
    let unknown = with(rule("Service"), &json!({"projectId": world.project}));
    assert_eq!(
        refusal(world.create(RULE, unknown, &owner).await),
        "Trigger Entity Type must be one of Incident, Alert, Profile, Trace, Exception, Log, Metric, DataSecurityIssue, CloudSaving."
    );
    Ok(())
}

/// A rule for Data Security, and one for savings, says all it does: what a create leaves out is
/// written in, and a later change is judged with what the rule holds.
#[tokio::test]
async fn a_rule_for_data_security_or_savings_says_all_it_does() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let telemetry = json!({
        "dataSecurityChecks": ["secrets-in-telemetry", "no-owner"],
        "dataSecurityContain": "Off",
    });
    let security = world.add_ai_rule("DataSecurityIssue", telemetry).await?;
    let saved = world.row(RULE, security).await?;
    let works =
        ["Analyze", "Contain", "Fix", "Judge"].map(|work| &saved[format!("dataSecurity{work}")]);
    assert_eq!(works, ["WithoutAsking", "Off", "Suggest", "Suggest"]);
    let two_off = json!({"dataSecurityAnalyze": "Off", "dataSecurityFix": "Off"});
    world.update(RULE, &[security], two_off, &owner).await?;
    let last_off = json!({"dataSecurityJudge": "Off"});
    assert_eq!(
        refusal(world.update(RULE, &[security], last_off, &owner).await),
        "A Data Security AI rule must turn on at least one kind of work: analyze, contain, fix or judge."
    );

    // Conditions on its lists of words, as the Dashboard writes them.
    let public = on("dataSecurityChecks", "HasAnyOf", &json!(["public-read"]));
    let public = json!({"criteria": public});
    world.update(RULE, &[security], public, &owner).await?;

    let savings = world.add_ai_rule("CloudSaving", json!({})).await?;
    let saved = world.row(RULE, savings).await?;
    let says = (
        &saved["cloudSavingAutonomy"],
        &saved["cloudSavingMonthlyLimit"],
    );
    assert_eq!(says, (&json!("Suggest"), &json!(500)));
    let production = json!({"cloudSavingEnvironments": ["Production"]});
    world.update(RULE, &[savings], production, &owner).await?;
    let act = json!({"cloudSavingAutonomy": "WithoutAsking"});
    let acts = world.update(RULE, &[savings], act.clone(), &owner).await;
    assert!(refusal(acts).starts_with("A rule that acts without asking must cover non-production"));
    // Its conditions, when it has them, say what it covers.
    let staging = on(
        "cloudSavingEnvironments",
        "HasNoneOf",
        &json!(["Production"]),
    );
    let staging = with(act, &json!({"criteria": staging}));
    world.update(RULE, &[savings], staging, &owner).await?;
    Ok(())
}

/// A savings rule has no notes. One saved with some before that was refused can be changed, also
/// by a client that sends them again, and be emptied of them, but is given no others. Any other
/// rule keeps notes.
#[tokio::test]
async fn a_savings_rule_is_given_no_notes() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    for no_notes in [json!(null), json!(""), json!(" \n")] {
        world
            .add_ai_rule("CloudSaving", json!({"aiContext": no_notes}))
            .await?;
    }
    let held = with(rule("CloudSaving"), &json!({"aiContext": "Ask Ada."}));
    let held = world.insert(RULE, held).await?;
    let limit = json!({"cloudSavingMonthlyLimit": 50});
    for changed in [
        limit.clone(),
        with(limit, &json!({"aiContext": "Ask Ada."})),
    ] {
        world.update(RULE, &[held], changed, &owner).await?;
    }
    let other = json!({"aiContext": "Ask Bo."});
    let refused = world.update(RULE, &[held], other.clone(), &owner).await;
    assert!(refusal(refused).starts_with("An AI rule for savings cannot have an AI context"));
    let metric = world.add_ai_rule("Metric", json!({})).await?;
    let both = world
        .update(RULE, &[metric, held], other.clone(), &owner)
        .await;
    assert!(refusal(both).starts_with("An AI rule for savings cannot have an AI context"));
    let notes = world.stored(RULE, "aiContext", &[metric, held]).await?;
    assert_eq!(notes, [json!(null), json!("Ask Ada.")]);

    world.update(RULE, &[metric], other, &owner).await?;
    let emptied = json!({"aiContext": null});
    world.update(RULE, &[held], emptied, &owner).await?;
    let notes = world.stored(RULE, "aiContext", &[metric, held]).await?;
    assert_eq!(notes, [json!("Ask Bo."), json!(null)]);
    Ok(())
}

/// One update of several rules is judged for each: one that cannot say it keeps all of them as
/// they were.
#[tokio::test]
async fn an_update_of_several_rules_is_judged_for_each() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let rules = [
        world
            .add_ai_rule("Incident", json!({"investigates": true}))
            .await?,
        world
            .add_ai_rule("Incident", json!({"investigates": false}))
            .await?,
    ];
    let fixes_off = json!({"fixes": false});
    let off = world.update(RULE, &rules, fixes_off.clone(), &owner).await;
    assert!(
        refusal(off).starts_with("An AI rule must investigate what it matches, fix it, or both.")
    );
    let fixes = world.stored(RULE, "fixes", &rules).await?;
    assert_eq!(fixes, [json!(true), json!(true)]);
    world.update(RULE, &rules[..1], fixes_off, &owner).await?;

    let rules = [rules[0], world.add_ai_rule("Log", json!({})).await?];
    let pattern = json!({"titlePattern": "database"});
    let update = world.update(RULE, &rules, pattern, &owner).await;
    assert_eq!(
        refusal(update),
        "Title Pattern can only be used by incident AI rules or alert AI rules."
    );
    Ok(())
}

/// A rule names at most so many servers and repositories, which is said before any is looked for.
#[tokio::test]
async fn a_rule_names_only_so_many_servers_and_repositories() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let id = world.add_ai_rule("Incident", json!({})).await?;
    for (list, most, records) in [
        ("externalMcpServers", 20, "MCP servers"),
        ("codeRepositories", 100, "code repositories"),
    ] {
        let named: Vec<Value> = (0..=most).map(|_| json!({"_id": Uuid::new_v4()})).collect();
        let too_many = json!({list: named});
        let refused = format!("A rule can name at most {most} {records}. Leave the list empty to let OneUptime AI use all of them.");
        let new = with(
            rule("Alert"),
            &with(too_many.clone(), &json!({"projectId": world.project})),
        );
        assert_eq!(refusal(world.create(RULE, new, &owner).await), refused);
        assert_eq!(
            refusal(world.update(RULE, &[id], too_many, &owner).await),
            refused
        );
    }
    Ok(())
}

/// A postmortem rule names at most ten templates, each counted once, however its list is sent.
/// One saved with more before it was held to that keeps them, and can be saved with fewer.
#[tokio::test]
async fn a_postmortem_rule_names_at_most_ten_templates() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let mut templates = Vec::new();
    for at in 10..23 {
        let template = json!({
            "templateName": format!("Template {at}"),
            "templateDescription": "An outage",
            "postmortemNote": "## What happened",
        });
        let template = world.insert("IncidentPostmortemTemplate", template).await?;
        templates.push(template);
    }
    let named = |templates: &[Uuid]| json!({"postmortemTemplates": templates});
    let new = |list: &Value| {
        let rule = json!({"name": Uuid::new_v4(), "projectId": world.project});
        with(rule, list)
    };
    let refused = "A postmortem rule can name at most 10 templates. Split the incidents it matches between two rules, or name fewer templates.";

    let eleven = named(&templates[..11]);
    let created = world.create(POSTMORTEM_RULE, new(&eleven), &owner).await;
    assert_eq!(refusal(created), refused);
    // Ten, one of them named twice.
    let mut ten: Vec<Value> = templates[..10]
        .iter()
        .map(|id| json!({"_id": id}))
        .collect();
    ten.push(json!(templates[0].to_string().to_uppercase()));
    let ten = new(&json!({"postmortemTemplates": ten}));
    let rule = world.create(POSTMORTEM_RULE, ten, &owner).await?;
    assert_eq!(world.templates_of(rule).await?, templates[..10]);
    let update = world.update(POSTMORTEM_RULE, &[rule], eleven, &owner).await;
    assert_eq!(refusal(update), refused);
    let (first, another) = (&templates[..1], &templates[10..11]);
    let added = world.change_templates(rule, another, &[]).await;
    assert_eq!(refusal(added), refused);
    // One in the place of another leaves ten.
    world.change_templates(rule, another, first).await?;
    assert_eq!(world.templates_of(rule).await?, templates[1..11]);

    let twelve = named(&templates[..12]);
    let saved_before = world.insert(POSTMORTEM_RULE, new(&twelve)).await?;
    let renamed = with(twelve, &json!({"name": "Database outages"}));
    world
        .update(POSTMORTEM_RULE, &[saved_before], renamed, &owner)
        .await?;
    assert_eq!(world.templates_of(saved_before).await?, templates[..12]);
    let others = named(&templates[1..13]);
    let updated = world
        .update(POSTMORTEM_RULE, &[saved_before], others, &owner)
        .await;
    assert_eq!(refusal(updated), refused);
    world.change_templates(saved_before, &[], first).await?;
    assert_eq!(world.templates_of(saved_before).await?, templates[1..12]);
    let two = named(&templates[1..3]);
    world
        .update(POSTMORTEM_RULE, &[saved_before], two, &owner)
        .await?;
    assert_eq!(world.templates_of(saved_before).await?, templates[1..3]);
    Ok(())
}

/// Picking a Runner is what lets OneUptime AI's commands run on it: only on the one picked.
#[tokio::test]
async fn a_runner_a_rule_picks_runs_oneuptime_ai_s_commands() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let mut runners = Vec::new();
    for name in ["Berlin", "Paris", "Rome", "Oslo"] {
        runners.push(world.add_runner(name, json!({})).await?);
    }
    let by_id = json!({"runnerId": runners[0]});
    world.add_ai_rule("Incident", by_id).await?;
    let runs = world.runs_ai_commands(&runners).await?;
    assert_eq!(runs, [true, false, false, false].map(|runs| json!(runs)));
    let as_record = json!({"runner": {"_id": runners[1]}});
    let changed = world.add_ai_rule("Incident", as_record).await?;
    let picked = json!({"runnerId": runners[2], "name": "Restarts"});
    world
        .update(RULE, &[changed], picked, &world.as_owner())
        .await?;
    let runs = world.runs_ai_commands(&runners).await?;
    assert_eq!(runs, [true, true, true, false].map(|runs| json!(runs)));

    // OneUptime's own update picks it in the project of the rule it writes.
    let picked = json!({"runnerId": runners[3], "investigates": true});
    world
        .update(RULE, &[changed], picked, &InteractionProps::root())
        .await?;
    assert_eq!(world.runs_ai_commands(&runners[3..]).await?, [json!(true)]);
    Ok(())
}

/// The Runner the Kubernetes agent chart installed never runs a rule's commands, so no rule is
/// given it. One saved with it before keeps it, however its form sends it again.
#[tokio::test]
async fn a_rule_is_never_given_the_kubernetes_agent_s_runner() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let agent = world.add_runner("kubernetes-agent/prod", json!({})).await?;
    let in_cluster = json!({"kubernetes": {"inCluster": true, "clusterIdentifier": "prod"}});
    let renamed = world
        .add_runner("Prod", json!({"hostInfo": in_cluster}))
        .await?;
    let refused = |name: &str| {
        format!("Runner \"{name}\" is the in-cluster Runner the Kubernetes agent chart installed. It runs kubectl for its own cluster only, never the Bash commands a rule composes, so it cannot be this rule's Runner. OneUptime AI reaches that cluster through its Kubernetes AI agent instead (the cluster's AI → Agent page), whatever Runner the rule picks. Pick a Runner you created under Runbooks → Runners, or none.")
    };
    let id = world.add_ai_rule("Incident", json!({})).await?;
    for (runner, name) in [(agent, "kubernetes-agent/prod"), (renamed, "Prod")] {
        for names in [
            json!({"runnerId": runner}),
            json!({"runner": {"_id": runner}}),
            json!({"commandRunners": [{"_id": runner}]}),
        ] {
            let new = with(names.clone(), &json!({"projectId": world.project}));
            let created = world.create(RULE, with(rule("Alert"), &new), &owner).await;
            assert_eq!(refusal(created), refused(name));
            let updated = world.update(RULE, &[id], names, &owner).await;
            assert_eq!(refusal(updated), refused(name));
        }
    }

    // Rules saved before OneUptime refused it, as their Runner and as a Command Runner.
    let mut held = Vec::new();
    for names in [
        json!({"runnerId": agent}),
        json!({"commandRunners": [{"_id": agent}]}),
    ] {
        held.push(world.insert(RULE, with(rule("Incident"), &names)).await?);
    }
    for (id, names) in held.iter().zip([
        json!({"runnerId": agent, "name": "Kept"}),
        json!({"commandRunners": [{"_id": agent}], "name": "Kept"}),
    ]) {
        world.update(RULE, &[*id], names, &owner).await?;
    }
    // Not where one update gives it to another rule.
    let given = json!({"runnerId": agent});
    let given = world.update(RULE, &[held[0], id], given, &owner).await;
    assert_eq!(refusal(given), refused("kubernetes-agent/prod"));
    assert_eq!(
        world.runs_ai_commands(&[agent, renamed]).await?,
        [json!(false), json!(false)]
    );
    Ok(())
}
