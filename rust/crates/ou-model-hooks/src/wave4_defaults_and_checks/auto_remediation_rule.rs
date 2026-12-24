//! Hooks of the AI rules (`AutoRemediationRuleService.ts`): what OneUptime AI does with the
//! incidents, alerts, telemetry, Data Security issues and savings a rule matches.
//!
//! - A rule investigates what it matches, fixes it, or both, and may wait first; its AI context
//!   and the servers and repositories it names are held to a size. A savings rule has no AI
//!   context.
//! - Its conditions are its own signal's ([`conditions`]), and a Data Security rule and a savings
//!   rule say what they do in columns of their own ([`data_security`], [`savings`]).
//! - Its Runner is one the project set up, never the in-cluster one the Kubernetes agent chart
//!   installed, and picking it lets OneUptime AI's commands run there (`RunnerAiCommandsPick.ts`).
//! - Its runbooks are none that a block keeps whoever writes it from running
//!   ([`crate::runbook_access`]).
//!
//! An update is judged for every rule it writes, over what each of them holds.

mod conditions;
mod data_security;
mod savings;

use super::project_id_of;
use crate::feed::is_uuid;
use crate::js;
use crate::runbook_access::{check_runbooks_of_changed_rules, check_runbooks_of_new_rule};
use crate::runner::is_kubernetes_agent_runner_row;
use crate::service_references::{
    projects_of, projects_to_check_update_in, rows_of_update, table_named,
};
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, resolve_reference_ids, CreateBy, DbError, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// `Fix With`: OneUptime AI, or the rule's runbooks (`AutoRemediationAction`).
const FIX_WITH: [&str; 2] = [WITH_ONEUPTIME_AI, WITH_RUNBOOKS];
const WITH_ONEUPTIME_AI: &str = "OneUptimeAI";
const WITH_RUNBOOKS: &str = "Runbooks";

/// The longest a rule may wait before OneUptime AI investigates: a day.
const LONGEST_WAIT_MINUTES: f64 = 1_440.0;

/// The rule's notes, which OneUptime AI reads whenever it works because the rule matched.
const AI_CONTEXT: &str = "aiContext";
/// `AI_RULE_AI_CONTEXT_MAX_CHARACTERS`: a quarter of what the project's own may hold.
const LONGEST_AI_CONTEXT: usize = 5_000;

/// `MAX_EXTERNAL_MCP_SERVERS_PER_RULE`: as many as a project may have.
const MOST_MCP_SERVERS: usize = 20;
/// `MAX_CODE_REPOSITORIES_PER_RULE`.
const MOST_CODE_REPOSITORIES: usize = 100;

/// The names a write gives the rule's Runner under.
const RUNNER_KEYS: [&str; 2] = ["runnerId", "runner"];

fn refused(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// What `written` says of `column`; nothing for a clear.
fn given<'a>(written: &'a PgRow, column: &str) -> Option<&'a Value> {
    written.get(column).filter(|value| !value.is_null())
}

/// "a or b", and "a, b or c" once there are more than two.
fn join_with_or(items: &[&str]) -> String {
    match items.split_last() {
        Some((last, [])) => (*last).to_string(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// What a rule says once it is updated, of the columns it is judged on: what is `written`, over
/// what it holds of `columns`.
fn once_written<'a>(
    rule: &PgRow,
    written: &PgRow,
    columns: impl IntoIterator<Item = &'a str>,
) -> PgRow {
    let mut values = written.clone();
    for column in columns {
        if let (false, Some(held)) = (values.contains_key(column), rule.get(column)) {
            values.insert(column.to_string(), held.clone());
        }
    }
    values
}

// ============================================================================
// What a rule says
// ============================================================================

/// How many records a list names, each once, whether by id or as records.
fn records_named(list: &Value) -> usize {
    let ids = resolve_reference_ids(list).into_iter();
    let ids: HashSet<String> = ids.map(|id| js::trim(&id).to_lowercase()).collect();
    ids.len()
}

/// Answered before any record the lists name is read.
fn check_lists_fit(written: &PgRow) -> Result<(), DbError> {
    for (list, most, records) in [
        ("externalMcpServers", MOST_MCP_SERVERS, "MCP servers"),
        (
            "codeRepositories",
            MOST_CODE_REPOSITORIES,
            "code repositories",
        ),
    ] {
        if given(written, list).is_some_and(|list| records_named(list) > most) {
            return Err(refused(format!(
                "A rule can name at most {most} {records}. Leave the list empty to let OneUptime AI use all of them."
            )));
        }
    }
    Ok(())
}

/// A rule investigates, fixes, or both: one that does neither does nothing, and would still
/// narrow what is fixed (`getAiRuleShapeProblem`).
fn check_shape(investigates: Option<&Value>, fixes: Option<&Value>) -> Result<(), DbError> {
    for (says, column) in [(investigates, "Investigates"), (fixes, "Fixes")] {
        if says.is_some_and(|says| !says.is_boolean()) {
            return Err(refused(format!("{column} must be true or false.")));
        }
    }
    // What a new rule leaves out is the column's default: it fixes, and does not investigate.
    if investigates != Some(&Value::Bool(true)) && fixes == Some(&Value::Bool(false)) {
        return Err(refused(
            "An AI rule must investigate what it matches, fix it, or both. Turn investigating or fixing on.",
        ));
    }
    Ok(())
}

/// A rule's wait is a whole number of minutes, at most a day, or nothing
/// (`getInvestigationRuleWaitProblem`).
fn check_wait(written: &PgRow) -> Result<(), DbError> {
    let minutes = match given(written, "onlyIfOpenAfterMinutes") {
        None => return Ok(()),
        Some(Value::Number(minutes)) => minutes.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) if !js::trim(text).is_empty() => js::string_to_number(text),
        Some(_) => f64::NAN,
    };
    let problem = if !minutes.is_finite() || minutes.fract() != 0.0 {
        "must be a whole number of minutes. Leave it empty to investigate right away."
    } else if minutes < 0.0 {
        "cannot be negative. Leave it empty to investigate right away."
    } else if minutes > LONGEST_WAIT_MINUTES {
        "can be at most 1440 minutes (a day)."
    } else {
        return Ok(());
    };
    Err(refused(format!("Only If Open After (Minutes) {problem}")))
}

/// `20000` as `20,000`.
fn with_commas(count: usize) -> String {
    let digits = count.to_string();
    let mut shown = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            shown.push(',');
        }
        shown.push(digit);
    }
    shown
}

/// A rule's AI context is text, counted as the person who writes it sees it: without the white
/// space at its ends, an emoji as one character (`getAiContextProblem`).
fn check_ai_context(written: &PgRow) -> Result<(), DbError> {
    let Some(context) = given(written, AI_CONTEXT) else {
        return Ok(());
    };
    let Some(text) = context.as_str() else {
        return Err(refused("The AI context must be text."));
    };
    let characters = js::trim(text).chars().count();
    if characters > LONGEST_AI_CONTEXT {
        return Err(refused(format!(
            "An AI rule's AI context can hold at most {} characters. This one has {}.",
            with_commas(LONGEST_AI_CONTEXT),
            with_commas(characters)
        )));
    }
    Ok(())
}

fn is_fix_with(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|value| FIX_WITH.contains(&value))
}

fn unknown_fix_with() -> DbError {
    refused(format!("Fix With must be one of: {}.", FIX_WITH.join(", ")))
}

/// What a new rule fixes with. A client written before rules had a Fix With names none, and
/// meant "run these runbooks" by a rule with runbooks and no AI flag; any other such rule is
/// OneUptime AI's (`getRemediationActionOnCreate`).
fn fix_with_of_new_rule(written: &PgRow) -> Result<Value, DbError> {
    match given(written, "remediationAction") {
        Some(says) if is_fix_with(says) => return Ok(says.clone()),
        Some(says) if says != "" => return Err(unknown_fix_with()),
        _ => {}
    }
    let runbooks = written.get("runbooks").and_then(Value::as_array);
    let runs_runbooks = runbooks.is_some_and(|runbooks| !runbooks.is_empty())
        && js::is_falsy(written.get("aiComposesCommands"))
        && js::is_falsy(written.get("aiSelectsRunbook"));
    Ok(json!(if runs_runbooks {
        WITH_RUNBOOKS
    } else {
        WITH_ONEUPTIME_AI
    }))
}

/// What a new rule does and matches (`assertNewRuleFits`): what a Data Security rule and a
/// savings rule leave out is written in.
fn prepare_new_rule(data: &mut PgRow) -> Result<(), DbError> {
    let signal = data.get("triggerEntityType").cloned();
    let signal = signal.as_ref().and_then(Value::as_str);
    match signal {
        Some(data_security::SIGNAL) => data_security::prepare_new(data)?,
        Some(savings::SIGNAL) => {
            data_security::check_says_nothing(data)?;
            savings::check_has_no_notes(data)?;
            savings::prepare_new(data)?;
        }
        _ => {
            data_security::check_says_nothing(data)?;
            check_shape(data.get("investigates"), data.get("fixes"))?;
        }
    }
    if signal != Some(savings::SIGNAL) {
        savings::check_says_nothing(data)?;
    }
    check_wait(data)?;
    check_ai_context(data)?;
    conditions::check(signal, data)?;
    let fix_with = fix_with_of_new_rule(data)?;
    data.insert("remediationAction".to_string(), fix_with);
    Ok(())
}

/// Which parts of a rule an update writes that are judged with what the rule holds.
#[derive(Debug, Clone, Copy)]
struct Changes {
    shape: bool,
    conditions: bool,
    data_security: bool,
    savings: bool,
    notes: bool,
}

impl Changes {
    fn of(written: &PgRow) -> Self {
        Self {
            shape: written.contains_key("investigates") || written.contains_key("fixes"),
            conditions: conditions::are_written(written),
            data_security: data_security::is_written(written),
            savings: savings::is_written(written),
            notes: given(written, AI_CONTEXT).is_some(),
        }
    }

    fn any(self) -> bool {
        self.shape || self.conditions || self.data_security || self.savings || self.notes
    }

    /// Refuses the update of `rule` that would leave it saying what it cannot.
    fn check(self, rule: &PgRow, written: &PgRow) -> Result<(), DbError> {
        let signal = rule.get("triggerEntityType").and_then(Value::as_str);
        let is_data_security = signal == Some(data_security::SIGNAL);
        let is_savings = signal == Some(savings::SIGNAL);
        if is_savings && (self.savings || self.conditions) {
            savings::check(&once_written(rule, written, savings::HELD_COLUMNS))?;
        } else if self.savings {
            savings::check_says_nothing(written)?;
        }
        // The notes it was saved with before they were refused may be sent again as they are.
        if is_savings && written.get(AI_CONTEXT) != rule.get(AI_CONTEXT) {
            savings::check_has_no_notes(written)?;
        }
        if self.data_security && is_data_security {
            let columns = data_security::WORKS.iter().map(|work| work.column);
            data_security::check(&once_written(rule, written, columns))?;
        } else if self.data_security {
            data_security::check_says_nothing(written)?;
        }
        // The two say what they do in columns of their own.
        if self.shape && !is_data_security && !is_savings {
            let says = |column| written.get(column).or_else(|| rule.get(column));
            check_shape(says("investigates"), says("fixes"))?;
        }
        if self.conditions {
            conditions::check(signal, written)?;
        }
        Ok(())
    }
}

// ============================================================================
// Its Runners
// ============================================================================

/// The Runner a write picks for its rules (`readWrittenRunnerIds`).
fn runner_picked(written: &PgRow) -> Vec<String> {
    let named = RUNNER_KEYS.iter().filter_map(|key| written.get(*key));
    let ids = named.filter_map(relation_id::read);
    ids.filter(|id| is_uuid(id)).collect()
}

/// The Command Runners in `row`, which a rule saved before rules were simplified may name.
fn command_runners(row: &PgRow) -> Vec<String> {
    let listed = row.get("commandRunners").filter(|list| list.is_array());
    let mut ids = listed.map(resolve_reference_ids).unwrap_or_default();
    ids.retain(|id| is_uuid(id));
    ids
}

/// The Runners of `query`, with what tells the Kubernetes agent chart's own apart.
async fn find_runners(
    ctx: HookContext<'_>,
    query: Value,
    at_most: usize,
) -> Result<Vec<PgRow>, DbError> {
    let query = match query {
        Value::Object(query) => query,
        _ => Map::new(),
    };
    let select = ["_id", "name", "hostInfo"].map(|column| (column.to_string(), Value::Bool(true)));
    let found = ctx
        .service
        .find_by(
            table_named("Runner")?,
            query,
            Some(&Map::from_iter(select)),
            None,
            0,
            u32::try_from(at_most).unwrap_or(u32::MAX),
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows)
}

fn is_agent_runner(runner: &PgRow) -> bool {
    let name = runner.get("name").and_then(Value::as_str);
    is_kubernetes_agent_runner_row(name, runner.get("hostInfo"))
}

/// The Runners a write names that the Kubernetes agent chart installed.
async fn agent_runners_named(ctx: HookContext<'_>, written: &PgRow) -> Result<Vec<PgRow>, DbError> {
    let mut ids = command_runners(written);
    ids.extend(runner_picked(written));
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let query = json!({"_id": {"_type": "Includes", "value": ids}});
    let mut runners = find_runners(ctx, query, ids.len()).await?;
    runners.retain(is_agent_runner);
    Ok(runners)
}

/// `getAgentCommandRunnerRefusal`.
fn agent_runner_refused(runner: &PgRow) -> DbError {
    let name = runner.get("name").and_then(Value::as_str).unwrap_or("");
    refused(format!(
        "Runner \"{name}\" is the in-cluster Runner the Kubernetes agent chart installed. It runs kubectl for its own cluster only, never the Bash commands a rule composes, so it cannot be this rule's Runner. OneUptime AI reaches that cluster through its Kubernetes AI agent instead (the cluster's AI → Agent page), whatever Runner the rule picks. Pick a Runner you created under Runbooks → Runners, or none."
    ))
}

/// Whether a rule names this Runner already, as its Runner or as a Command Runner.
fn holds_runner(rule: &PgRow, runner: &PgRow) -> bool {
    let Some(id) = runner.get("_id").and_then(relation_id::read) else {
        return false;
    };
    let mut held = command_runners(rule);
    held.extend(rule.get("runnerId").and_then(relation_id::read));
    held.iter().any(|held| held.eq_ignore_ascii_case(&id))
}

/// Lets OneUptime AI's commands run on the Runner a write picks, where it is one a project of
/// `projects` set up (`RunnerAiCommandsPick`): the pick is the consent, there is no switch on the
/// Runner. Never a global Runner, nor a Kubernetes agent's, whose registration decides it.
async fn allow_runner_picked(
    ctx: HookContext<'_>,
    projects: &[String],
    ids: &[String],
) -> Result<(), DbError> {
    if ids.is_empty() {
        return Ok(());
    }
    for project in projects {
        let query = json!({
            "_id": {"_type": "Includes", "value": ids},
            "projectId": project,
            "isGlobalRunner": false,
            "canRunAiCommands": false,
        });
        for runner in find_runners(ctx, query, ids.len()).await? {
            let id = runner.get("_id").and_then(relation_id::read);
            let id = id.and_then(|id| Uuid::parse_str(&id).ok());
            let (Some(id), false) = (id, is_agent_runner(&runner)) else {
                continue;
            };
            let allowed = PgRow::from_iter([("canRunAiCommands".to_string(), Value::Bool(true))]);
            let root = InteractionProps::root();
            ctx.service
                .update_one_by_id(table_named("Runner")?, id, allowed, None, &root)
                .await?;
            tracing::info!(runner = %id, project, "a rule picked the Runner for OneUptime AI's commands, so it runs them now");
        }
    }
    Ok(())
}

#[derive(Debug, Default)]
pub(super) struct AutoRemediationRuleHooks;

#[async_trait]
impl ModelHooks for AutoRemediationRuleHooks {
    async fn check_create_before_references(
        &self,
        _ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        check_lists_fit(&create_by.data)
    }

    async fn check_update_before_references(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        check_lists_fit(&update_by.data)
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        prepare_new_rule(&mut create_by.data)?;
        check_runbooks_of_new_rule(ctx, &create_by).await?;
        if let Some(runner) = agent_runners_named(ctx, &create_by.data).await?.first() {
            return Err(agent_runner_refused(runner));
        }
        let project = project_id_of(&create_by.data, &create_by.props);
        let projects: Vec<String> = project.into_iter().collect();
        allow_runner_picked(ctx, &projects, &runner_picked(&create_by.data)).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_wait(&update_by.data)?;
        check_ai_context(&update_by.data)?;
        // Left out, it stays what it is; it cannot be cleared.
        let fix_with = update_by.data.get("remediationAction");
        if fix_with.is_some_and(|says| !is_fix_with(says)) {
            return Err(unknown_fix_with());
        }
        check_runbooks_of_changed_rules(ctx, &mut update_by).await?;

        let picked = runner_picked(&update_by.data);
        let agent_runners = agent_runners_named(ctx, &update_by.data).await?;
        let changes = Changes::of(&update_by.data);
        if agent_runners.is_empty() && !changes.any() {
            if !picked.is_empty() {
                let projects = projects_to_check_update_in(ctx, &mut update_by).await?;
                allow_runner_picked(ctx, &projects, &picked).await?;
            }
            return Ok(OnUpdate::new(update_by));
        }

        let mut columns = vec![
            "runnerId",
            "triggerEntityType",
            "investigates",
            "fixes",
            AI_CONTEXT,
        ];
        columns.extend(data_security::WORKS.iter().map(|work| work.column));
        columns.extend(savings::HELD_COLUMNS);
        let rules = rows_of_update(ctx, &mut update_by, &columns, &["commandRunners"]).await?;
        for rule in &rules {
            changes.check(rule, &update_by.data)?;
        }
        // The rule's form sends its stored Runner again though its list no longer offers it, so a
        // rule keeps the agent's Runner it was saved with; none is given one.
        for runner in &agent_runners {
            if !rules.iter().all(|rule| holds_runner(rule, runner)) {
                return Err(agent_runner_refused(runner));
            }
        }
        let projects = projects_of(&rules, &update_by.props);
        allow_runner_picked(ctx, &projects, &picked).await?;
        Ok(OnUpdate::new(update_by))
    }
}
