//! Ask AI changes a workflow (Node's `UpdateWorkflowTool`, #5945): its name, its description, or
//! its steps and connections, written as a draft of the whole workflow.
//!
//! The draft is laid over the graph it changes, so a step that stays keeps its card, and its
//! settings where the draft gives none. The card says what the change does to the steps, and
//! that a workflow that is on runs it next.
//!
//! What the change was proposed on is kept in its arguments, written by OneUptime over whatever
//! the model sent. Approved after somebody saved the workflow again, the change is made on top of
//! that save, or not at all (#6274). It is saved only while the workflow is at the revision its
//! graph was made over, and made again where another save lands in between (#6257). Each change is
//! a version of its own in the workflow's history, which says that Ask AI made it (#6258).
//!
//! The model writes the draft from the steps as it last read them. What was saved after that, and
//! what the change would undo of it, the card says; where nobody would approve it, in Auto-run,
//! such a change is not made (#6291).

use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DatabaseRequestType, DbError, UpdateBy, WriteSource};
use ou_workflow::builder::{
    check_workflow_draft_over, lint_graph, read_workflow_draft, WorkflowDraft, WorkflowLintIssue,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::cards::LinePart;
use super::reads::{read_as_person, row_flag};
use super::words::{text, CardWords, Sentence};
use super::workflow::{
    card_facts, connections_schema, describe_saved, graph_revision_of, read_workflow_name,
    step_fingerprints, steps_schema, utf16_prefix, workflow_card, MAX_WORKFLOW_DESCRIPTION_LENGTH,
    WORKFLOW_TURNED_OFF,
};
use super::{
    arg_string, update_permissions, ActionFailure, ActionResult, NotRunWithoutApproval, Prepared,
    SetupAction, SetupActionContext, SetupRefusal,
};
use crate::ask_ai::records_seen::{workflow_known, RecordSeen};
use crate::workflow_draft::rebase::{
    build_over, propose, rebase, ProposedOn, Rebase, WORKFLOW_DRAFT_PROPOSED_ON_KEY,
};
use crate::workflow_draft::seen::{see_saved_change, steps_undone_unseen};
use crate::workflow_draft::shown::{settings_not_written, with_left_out_data_hidden};
use crate::workflow_draft::stored::{draft_from_graph, step_changes, StepChanges};
use crate::workflow_draft::{title_of_step, StepFingerprints};

/// The action that changes a workflow.
pub const UPDATE_WORKFLOW: &str = "update_workflow";

const DESCRIPTION: &str = "Change a workflow: its name, its description, or its steps and connections. Read it first with query_workflows and includeSteps. To change the steps, pass the whole draft as it should be: a step left out is removed, and a step with the same id keeps its place on the canvas. Leave out the arguments of a step you are not changing, and it keeps them. A setting reading [hidden] or [redacted...] stays as saved. A workflow that is on takes the change at its next run. Asked from a workflow's page, workflowId can be left out. Use this when the user asks you to change, fix or add to a workflow.";

/// The card's title and lines (`AI_ACTION_TITLES`, `AI_ACTION_LINES`).
const TITLE_UNNAMED: &str = "Update workflow";
const TITLE: &str = "Update workflow {{workflow}}";
const ADDS_STEPS: &str = "Adds {{steps}}.";
const REMOVES_STEPS: &str = "Removes {{steps}}.";
const CHANGES_STEPS: &str = "Changes {{steps}}.";
const UNDOES_SAVED_SINCE: &str =
    "This change undoes what was saved after Ask AI read the workflow: {{steps}}.";
const NOT_READ: &str = "Ask AI wrote this change without reading the workflow's steps, so it may remove or change steps it has not seen.";
const WORKFLOW_IS_ON: &str = "This workflow is on, so its next run uses the change.";

/// What the record of a change that was not made says of it (`UNSEEN_CHANGE_SUMMARIES`).
const SAVED_SINCE_READ: &str = "Not made: the workflow was saved after Ask AI read it.";
const STEPS_NOT_READ: &str = "Not made: Ask AI had not read the workflow's steps.";

/// The citation, and the card a change leaves under the answer (`AI_TOOL_CITATIONS`,
/// `AI_ACTION_CARD_LINES`).
const UPDATED_WORKFLOW_CITATION: &str = "Updated workflow \"{{name}}\"";
const WORKFLOW_UPDATED: &str = "Workflow updated";
const ON_NEXT_RUN: &str = "Turned on: its next run uses this";
const SAVED_SINCE_KEPT: &str = "Changes saved after this was proposed were kept";

/// A change is made again this many times while the workflow is saved under it
/// (`MAX_SAVE_ATTEMPTS`).
const MAX_SAVE_ATTEMPTS: u32 = 3;
/// The most steps a sentence names (`MAX_STEPS_NAMED`).
const MAX_STEPS_NAMED: usize = 5;

/// `PROPOSE_AGAIN`.
const PROPOSE_AGAIN: &str = "Read the workflow again with query_workflows and includeSteps, tell the user it changed after you proposed this, and propose the change again on the workflow as it is now.";
/// `UPDATE_WORKFLOW_PROBLEMS.notProposed`.
const NOT_PROPOSED: &str = "OneUptime cannot tell which version of this workflow this change was proposed on, so it was not made, and nothing was changed. Read the workflow again with query_workflows and includeSteps, and propose the change again.";

/// A workflow as a change reads it, as the person.
struct Workflow {
    id: Uuid,
    name: String,
    graph: Option<Value>,
    /// How many times its graph was saved.
    revision: i64,
    is_on: bool,
    is_archived: bool,
}

/// The workflow a call is about: its `workflowId`, or the one on screen (`getWorkflowId`).
fn workflow_id_of(args: &Map<String, Value>, ctx: &SetupActionContext) -> Option<String> {
    let on_screen = || {
        let page = ctx.page.as_ref().filter(|page| page.kind == "Workflow")?;
        let id = page.entity_id.as_deref()?;
        Uuid::parse_str(id).ok().map(|_| id)
    };
    arg_string(args, "workflowId")
        .or_else(on_screen)
        .map(str::to_string)
}

/// The workflow of this id, when the person can read one (`readWorkflowToChange`).
async fn read_workflow(id: &str, ctx: &SetupActionContext) -> Result<Option<Workflow>, DbError> {
    let Ok(id) = Uuid::parse_str(id) else {
        return Ok(None);
    };
    let query = Map::from_iter([("_id".to_string(), json!(id.to_string()))]);
    let columns = ["name", "graph", "graphRevision", "isEnabled", "isArchived"];
    let rows = read_as_person(ctx, "Workflow", query, &columns, None, 1).await?;
    Ok(rows.into_iter().next().map(|mut row| Workflow {
        id,
        name: row
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        revision: graph_revision_of(&row),
        is_on: row_flag(&row, "isEnabled"),
        is_archived: row_flag(&row, "isArchived"),
        graph: row.remove("graph").filter(|graph| !graph.is_null()),
    }))
}

/// The workflow a change is saved to: one the person can read, and not archived
/// (`readWorkflowToSave`).
async fn read_workflow_to_save(
    id: &str,
    ctx: &SetupActionContext,
) -> Result<Workflow, ActionFailure> {
    let workflow = read_workflow(id, ctx).await?.ok_or_else(|| {
        ActionFailure::BadData(format!(
            "There is no workflow {id} that this user can read."
        ))
    })?;
    if workflow.is_archived {
        return Err(ActionFailure::BadData(
            "This workflow is archived. Ask the user to unarchive it first.".to_string(),
        ));
    }
    Ok(workflow)
}

/// The draft a call writes; none when it writes no steps.
fn draft_written(args: &Map<String, Value>) -> Option<WorkflowDraft> {
    args.get("steps")?.as_array()?;
    Some(read_workflow_draft(args))
}

/// The Builder's title of a step: of the workflow's own, or else the draft's.
fn title_of(step_id: &str, graph: Option<&Value>, draft: &WorkflowDraft) -> String {
    draft_from_graph(graph)
        .steps
        .iter()
        .chain(&draft.steps)
        .find(|step| step.id == step_id)
        .map_or_else(
            || step_id.to_string(),
            |step| title_of_step(&step.component_id),
        )
}

/// Steps as a version's changes name them, "Log" (log-1): the first few, and how many more
/// (`nameSteps`).
fn name_steps(step_ids: &[String], graph: Option<&Value>, draft: &WorkflowDraft) -> String {
    let named: Vec<String> = step_ids
        .iter()
        .take(MAX_STEPS_NAMED)
        .map(|step_id| format!("\"{}\" ({step_id})", title_of(step_id, graph, draft)))
        .collect();
    let more = step_ids.len().saturating_sub(named.len());
    let named = named.join(", ");
    if more > 0 {
        format!("{named} and {more} more")
    } else {
        named
    }
}

/// What a change does to a workflow's steps, for the person to approve
/// (`describeChangesForPerson`).
fn change_lines(changes: &StepChanges) -> Vec<Sentence> {
    [
        (ADDS_STEPS, &changes.added),
        (REMOVES_STEPS, &changes.removed),
        (CHANGES_STEPS, &changes.changed),
    ]
    .into_iter()
    .filter(|(_, titles)| !titles.is_empty())
    .map(|(template, titles)| Sentence::of(template, vec![("steps", text(titles.join(", ")))]))
    .collect()
}

/// What a change undoes of what Ask AI never saw, and what that means for it (`UnseenChange`).
struct UnseenChange {
    line: Sentence,
    not_run: NotRunWithoutApproval,
}

/// What the change would undo that was saved after Ask AI last saw the workflow's steps
/// (`findUnseenChange`), by what the conversation showed the model, never by what the model
/// says. None when it undoes nothing of the kind, and where nobody keeps what the model saw.
fn unseen_change(
    workflow: &Workflow,
    draft: &WorkflowDraft,
    changed: &Value,
    fingerprints: &StepFingerprints,
    ctx: &SetupActionContext,
) -> Option<UnseenChange> {
    let records = ctx.records_seen.as_deref()?;
    let known = workflow_known(records, &workflow.id.to_string());
    let graph = workflow.graph.as_ref();
    let undone = steps_undone_unseen(known.as_ref(), graph, Some(changed), fingerprints);
    if undone.is_empty() {
        return None;
    }
    let named = name_steps(&undone, graph, draft);
    if known.is_none() {
        return Some(UnseenChange {
            line: Sentence::plain(NOT_READ),
            not_run: NotRunWithoutApproval {
                told_model: format!("Not done: You have not read this workflow's steps, so this change would remove or change steps you have not seen: {named}. So it was not made, and nothing was changed. Read its steps with query_workflows and includeSteps first, then make your change on the workflow as it is."),
                summary: STEPS_NOT_READ.to_string(),
                reason: None,
            },
        });
    }
    let titles: Vec<String> = undone
        .iter()
        .map(|step_id| title_of(step_id, graph, draft))
        .collect();
    Some(UnseenChange {
        line: Sentence::of(UNDOES_SAVED_SINCE, vec![("steps", text(titles.join(", ")))]),
        not_run: NotRunWithoutApproval {
            told_model: format!("Not done: This workflow was saved after you last read its steps, and this change would undo what was saved since: {named}. So it was not made, and nothing was changed. Read the workflow again with query_workflows and includeSteps, tell the user it changed since you read it, and make your change on the workflow as it is now."),
            summary: SAVED_SINCE_READ.to_string(),
            reason: None,
        },
    })
}

/// A change to a workflow's graph, as it is saved (`GraphChange`).
struct GraphMade {
    graph: Value,
    /// The revision of the graph it is saved over: it is saved only while the workflow is at it.
    revision: i64,
    /// What was saved since the change was proposed, and kept; none when nothing was.
    kept_since: Option<StepChanges>,
}

/// The first thing the Builder says of the change made on top of a save that it says neither of
/// the change saved as it is nor of the workflow as it is (`findIssueOfRebase`): a step the one
/// adds reads a step the other takes out, say.
fn issue_of_both(
    rebased: &Value,
    replacing: &Value,
    current: Option<&Value>,
) -> Option<WorkflowLintIssue> {
    let mut known = lint_graph(replacing);
    known.extend(current.map(lint_graph).unwrap_or_default());
    lint_graph(rebased).into_iter().find(|issue| {
        !known.iter().any(|other| {
            other.rule == issue.rule
                && other.component_id == issue.component_id
                && other.argument_id == issue.argument_id
                && other.message == issue.message
        })
    })
}

/// The graph a draft saves, over the workflow as it was just read (`makeGraphChange`). Nobody
/// saved it since the change was proposed: the draft, as the card said. Somebody did: the change
/// on top of what they saved, when the two touch different steps and leave nothing between them
/// to fix.
fn make_graph(
    draft: &WorkflowDraft,
    proposed_on: &ProposedOn,
    workflow: &Workflow,
    fingerprints: &StepFingerprints,
) -> Result<GraphMade, ActionFailure> {
    let graph = workflow.graph.as_ref();
    let revision = workflow.revision;
    // The draft saved as it is, without looking at what was saved since.
    let replacing = build_over(draft, graph);
    if revision == proposed_on.graph_revision {
        return Ok(GraphMade {
            graph: replacing,
            revision,
            kept_since: None,
        });
    }
    let rebased = match rebase(draft, proposed_on, graph, fingerprints) {
        Rebase::Made(rebased) => rebased,
        Rebase::StepsChanged(step_ids) => {
            return Err(ActionFailure::Conflict(format!(
                "This workflow was saved again after this change was proposed, and that save changed steps this change touches too: {}. So this change was not made, and nothing was changed. {PROPOSE_AGAIN}",
                name_steps(&step_ids, graph, draft)
            )))
        }
        Rebase::NotTogether(problems) => {
            return Err(ActionFailure::Conflict(format!(
                "This workflow was saved again after this change was proposed, and this change cannot be made on top of what was saved: {} Nothing was changed. {PROPOSE_AGAIN}",
                problems.join(" ")
            )))
        }
    };
    if let Some(issue) = issue_of_both(&rebased, &replacing, graph) {
        let step = issue
            .component_id
            .map(|step_id| format!("{step_id}: "))
            .unwrap_or_default();
        return Err(ActionFailure::Conflict(format!(
            "This workflow was saved again after this change was proposed. Made on top of what was saved, this change would leave something to fix that neither had on its own: {step}{} So it was not made, and nothing was changed. {PROPOSE_AGAIN}",
            issue.message
        )));
    }
    Ok(GraphMade {
        kept_since: Some(step_changes(Some(&replacing), Some(&rebased))),
        graph: rebased,
        revision,
    })
}

/// Saves the columns `data` of a workflow as the person: what they may not change in the
/// Builder, this does not. With `made_over`, only while its graph is at that revision.
async fn save(
    id: Uuid,
    data: Map<String, Value>,
    made_over: Option<i64>,
    ctx: &SetupActionContext,
) -> Result<(), DbError> {
    let table = find_table("Workflow")
        .ok_or_else(|| DbError::Database("the Workflow table is not known".to_string()))?;
    let mut props = ctx.props.clone();
    props.tenant_id = Some(ctx.project_id.to_string());
    // The change is Ask AI's, so the history keeps it as a version of its own, and the version
    // before it is the workflow just as Ask AI found it.
    props.write_source = Some(WriteSource::AskAi);
    let mut update = UpdateBy::by_id(id, data, props.clone());
    if let Some(revision) = made_over {
        update
            .misc_data_props
            .insert("graphRevision".to_string(), json!(revision));
    }
    if ctx.service.update_by(table, update).await? > 0 {
        return Ok(());
    }
    Err(ctx
        .service
        .get_unwritten_by_id_error(table, id, &props, DatabaseRequestType::Update)
        .await)
}

/// Saves a change to the steps with the other columns it writes (`saveGraphChange`). Where a
/// save landed after the workflow was read, the change is made again over the workflow as it is
/// then, a few times at most, and `workflow` is that one.
async fn save_steps(
    draft: &WorkflowDraft,
    proposed_on: &ProposedOn,
    others: &Map<String, Value>,
    workflow: &mut Workflow,
    fingerprints: &StepFingerprints,
    ctx: &SetupActionContext,
) -> Result<GraphMade, ActionFailure> {
    let mut attempt = 1;
    loop {
        let made = make_graph(draft, proposed_on, workflow, fingerprints)?;
        let mut data = others.clone();
        data.insert("graph".to_string(), made.graph.clone());
        match save(workflow.id, data, Some(made.revision), ctx).await {
            Ok(()) => return Ok(made),
            Err(DbError::Conflict(_)) if attempt < MAX_SAVE_ATTEMPTS => attempt += 1,
            Err(DbError::Conflict(_)) => {
                return Err(ActionFailure::Conflict(format!(
                    "This workflow kept being saved while this change was being made, so it was not made, and nothing was changed. {PROPOSE_AGAIN}"
                )))
            }
            Err(error) => return Err(error.into()),
        }
        *workflow = read_workflow_to_save(&workflow.id.to_string(), ctx).await?;
    }
}

/// What was saved since the change was proposed and kept, for the model (`describeKeptSince`).
fn describe_kept_since(kept: &StepChanges) -> String {
    let parts: Vec<String> = [
        ("it added", &kept.added),
        ("it removed", &kept.removed),
        ("it changed", &kept.changed),
    ]
    .into_iter()
    .filter(|(_, titles)| !titles.is_empty())
    .map(|(did, titles)| format!("{did} {}", titles.join(", ")))
    .collect();
    let parts = if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join("; "))
    };
    format!("It had been saved again after this change was proposed{parts}. That save changed other steps, so it was kept, and this change was made on top of it. Tell the user the workflow had changed since you proposed this, and that what was saved then was kept.")
}

/// The change to the steps that was saved, for the answer.
struct StepsSaved {
    made: GraphMade,
    /// The settings that stayed as they were, since what was written had a hidden part in it.
    not_written: Vec<String>,
    record_seen: RecordSeen,
}

/// Makes the change a call writes to the steps, on top of what was saved since it was proposed.
async fn change_steps(
    written: WorkflowDraft,
    args: &Map<String, Value>,
    others: &Map<String, Value>,
    workflow: &mut Workflow,
    ctx: &SetupActionContext,
) -> Result<StepsSaved, ActionFailure> {
    let not_written = settings_not_written(&written, workflow.graph.as_ref());
    let draft = with_left_out_data_hidden(written);
    let proposed_on = ProposedOn::read(args.get(WORKFLOW_DRAFT_PROPOSED_ON_KEY));
    let is_as_proposed = proposed_on
        .as_ref()
        .is_none_or(|on| on.graph_revision == workflow.revision);
    if is_as_proposed {
        // What the model made a mistake in comes back to it, in words it can act on. Made on top
        // of another save, the two are checked together.
        let problems = check_workflow_draft_over(&draft, workflow.graph.as_ref());
        if !problems.is_empty() {
            return Err(ActionFailure::BadData(format!(
                "Nothing was saved. Fix these and try again: {}",
                problems.join(" ")
            )));
        }
    }
    let proposed_on =
        proposed_on.ok_or_else(|| ActionFailure::BadData(NOT_PROPOSED.to_string()))?;
    let fingerprints = step_fingerprints(&ctx.pool, &ctx.service).await?;
    let made = save_steps(&draft, &proposed_on, others, workflow, &fingerprints, ctx).await?;
    // It saw the steps this change touches, and what leads to and from them, as it saved them;
    // every other step as it saw it before, whatever this save kept of someone else's.
    let touched: Vec<&str> = proposed_on
        .steps
        .iter()
        .map(|step| step.id.as_str())
        .collect();
    let record_seen = see_saved_change(
        &workflow.id.to_string(),
        &touched,
        workflow.graph.as_ref(),
        &made.graph,
        made.revision + 1,
        &fingerprints,
    );
    Ok(StepsSaved {
        made,
        not_written,
        record_seen,
    })
}

/// `update_workflow` (Node's `UpdateWorkflowTool`).
#[derive(Debug)]
pub struct UpdateWorkflow;

#[async_trait]
impl SetupAction for UpdateWorkflow {
    fn name(&self) -> &'static str {
        UPDATE_WORKFLOW
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "workflowId": {
                    "type": "string",
                    "description": "The workflow to change. Defaults to the one on the user's page."
                },
                "name": { "type": "string", "description": "A new name." },
                "description": { "type": "string", "description": "A new description." },
                "steps": steps_schema(),
                "connections": connections_schema()
            }
        })
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![update_permissions("Workflow")]
    }

    fn products(&self) -> &'static [ProductKey] {
        &[ProductKey::Workflows]
    }

    fn plan_order(&self) -> u32 {
        u32::MAX
    }

    fn is_setup_action(&self) -> bool {
        false
    }

    fn title(&self, _args: &Map<String, Value>) -> Sentence {
        // By its name once the prepare has read it, as the person.
        Sentence::plain(TITLE_UNNAMED)
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        let workflow_id = workflow_id_of(&args, ctx);
        let mut arguments = args;
        // Written by OneUptime alone: the model's could only make a stale change look current.
        arguments.remove(WORKFLOW_DRAFT_PROPOSED_ON_KEY);
        let mut words = CardWords {
            described_arguments: vec!["steps".to_string(), "connections".to_string()],
            ..CardWords::default()
        };
        let mut not_run_without_approval = None;
        let workflow = match &workflow_id {
            Some(id) => {
                arguments.insert("workflowId".to_string(), json!(id));
                // Running the action says why it cannot be read.
                read_workflow(id, ctx).await.ok().flatten()
            }
            None => None,
        };
        if let Some(workflow) = workflow {
            let graph = workflow.graph.as_ref();
            // A draft that cannot be saved says so when it runs.
            let draft = draft_written(&arguments)
                .map(with_left_out_data_hidden)
                .filter(|draft| check_workflow_draft_over(draft, graph).is_empty());
            let fingerprints = step_fingerprints(&ctx.pool, &ctx.service).await;
            if let (Some(draft), Ok(fingerprints)) = (draft, fingerprints) {
                // Compared as they would be saved, so a setting read back hidden is no change.
                let changed = build_over(&draft, graph);
                words.description = change_lines(&step_changes(graph, Some(&changed)));
                if let Some(unseen) = unseen_change(&workflow, &draft, &changed, &fingerprints, ctx)
                {
                    words.description.push(unseen.line);
                    not_run_without_approval = Some(unseen.not_run);
                }
                let proposed_on = propose(&draft, graph, workflow.revision, &fingerprints);
                arguments.insert(
                    WORKFLOW_DRAFT_PROPOSED_ON_KEY.to_string(),
                    proposed_on.to_json(),
                );
            }
            if workflow.is_on {
                words.description.push(Sentence::plain(WORKFLOW_IS_ON));
            }
            if !workflow.name.is_empty() {
                words.title = Some(Sentence::of(
                    TITLE,
                    vec![("workflow", text(&workflow.name))],
                ));
                words.named_arguments = vec!["workflowId".to_string()];
            }
        }
        Prepared {
            arguments,
            words,
            not_run_without_approval,
        }
    }

    async fn check(
        &self,
        _args: &Map<String, Value>,
        _ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        None
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        let workflow_id = workflow_id_of(args, ctx).ok_or_else(|| {
            ActionFailure::BadData(
                "workflowId is required: find it with query_workflows.".to_string(),
            )
        })?;
        let mut workflow = read_workflow_to_save(&workflow_id, ctx).await?;
        let mut others = Map::new();
        if arg_string(args, "name").is_some() {
            others.insert("name".to_string(), json!(read_workflow_name(args)?));
        }
        if let Some(description) = arg_string(args, "description") {
            others.insert(
                "description".to_string(),
                json!(utf16_prefix(description, MAX_WORKFLOW_DESCRIPTION_LENGTH)),
            );
        }
        let changed = match draft_written(args) {
            Some(written) => Some(change_steps(written, args, &others, &mut workflow, ctx).await?),
            None if others.is_empty() => {
                return Err(ActionFailure::BadData(
                    "Nothing to change: pass a name, a description, or steps and connections."
                        .to_string(),
                ))
            }
            None => {
                // No graph is saved, so none has to be as it was read.
                save(workflow.id, others.clone(), None, ctx).await?;
                None
            }
        };
        Ok(changed_result(&workflow, &others, changed))
    }
}

/// What the model is told of a change that was made, and the card it leaves.
fn changed_result(
    workflow: &Workflow,
    others: &Map<String, Value>,
    changed: Option<StepsSaved>,
) -> ActionResult {
    let id = workflow.id.to_string();
    let name = others
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&workflow.name);
    let mut saved = format!("Updated workflow \"{name}\".");
    let mut line = vec![LinePart::Sentence(Sentence::plain(if workflow.is_on {
        ON_NEXT_RUN
    } else {
        WORKFLOW_TURNED_OFF
    }))];
    let mut facts = None;
    let mut issues = Vec::new();
    if let Some(changed) = &changed {
        if let Some(kept) = &changed.made.kept_since {
            saved = format!("{saved} {}", describe_kept_since(kept));
            line.push(LinePart::Sentence(Sentence::plain(SAVED_SINCE_KEPT)));
        }
        if !changed.not_written.is_empty() {
            saved = format!(
                "{saved} Not changed, because a part of the value you wrote was hidden from you: {}. What was saved there stays. Tell the user to set it in the Builder.",
                changed.not_written.join(", ")
            );
        }
        // The steps it has now: with what was kept, when it was made on top of a save.
        issues = lint_graph(&changed.made.graph);
        facts = Some(card_facts(
            &draft_from_graph(Some(&changed.made.graph)),
            &issues,
        ));
    }
    ActionResult {
        text_for_llm: describe_saved(&saved, &id, workflow.is_on, &issues),
        row_count: 1,
        citation: Sentence::of(UPDATED_WORKFLOW_CITATION, vec![("name", text(name))]),
        citation_target: Some(json!({
            "type": "WorkflowBuilder",
            "params": { "workflowId": id }
        })),
        card: Some(workflow_card(WORKFLOW_UPDATED, name, &id, line, facts)),
        record_seen: changed.map(|changed| vec![changed.record_seen]),
    }
}

#[cfg(test)]
#[path = "workflow_change_tests.rs"]
mod tests;
