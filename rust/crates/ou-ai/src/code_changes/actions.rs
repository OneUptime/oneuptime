//! The two actions that write code from a chat (Node's `CommitCodeToBranchTool` and
//! `OpenCodePullRequestTool`): a commit to a branch the person names, and a pull request from a
//! new branch. Neither writes to the default branch, and neither merges.

use std::future::Future;
use std::time::Duration;

use async_trait::async_trait;
use ou_code_host::hosts::types::CodeHostOpenedPullRequest;
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::approved::ApprovedChange;
use super::asked::AskedChange;
use super::changes::{changes_schema, listed};
use super::policy::not_allowed;
use super::words::ChangeKind;
use super::{installed, proposal, CodeChanges, AI_BRANCH_PREFIX};
use crate::ask_ai::carried_records::{carried_by_pull_request, CarriedRecords};
use crate::change_code::CodeToolRepository;
use crate::code_fix::reviewers::NewPullRequest;
use crate::setup_actions::words::{term, text, CardWords, PluralTemplate, Sentence, SentenceValue};
use crate::setup_actions::{
    update_permissions, ActionFailure, ActionResult, Prepared, SetupAction, SetupActionContext,
    SetupRefusal,
};
use crate::tool_serialize::arg_string;

/// The titles of the two (`AI_ACTION_PLURAL_TITLES.commitFiles`,
/// `AI_ACTION_TITLES.openPullRequest`, `AI_ACTION_TERMS`).
const COMMIT_FILES: PluralTemplate = PluralTemplate {
    one: "Commit {{count}} file to {{branch}}",
    other: "Commit {{count}} files to {{branch}}",
};
const OPEN_PULL_REQUEST: &str = "Open pull request: {{title}}";
const A_BRANCH: &str = "a branch";
const UNTITLED: &str = "Untitled";

/// What the answer cites of what they made (`AI_TOOL_CITATIONS`, `AI_TOOL_CITATION_PLURALS`).
const COMMIT_CITED: &str = "Commit {{sha}} on {{branch}} ({{files}})";
const FILES: PluralTemplate = PluralTemplate {
    one: "{{count}} file",
    other: "{{count}} files",
};
const PULL_REQUEST_CITED: &str = "PR {{number}}: {{title}}";
const MERGE_REQUEST_CITED: &str = "MR {{number}}: {{title}}";

/// Why no pull request was opened: whom its words are for could not be told.
const CARRIED_NOT_READ: &str = "OneUptime could not read which incidents and alerts this conversation is about, so no pull request was opened. Nothing was written to the repository";
/// Said to whoever reviews a pull request of a chat's, under its description.
const PROPOSED_BY: &str = "_Proposed by OneUptime AI from a chat conversation. Review carefully before merging: this change was written by an agent that reads production telemetry._";

/// The longest title (and repository's name) and description OneUptime keeps of a pull request.
const MAX_TITLE_KEPT: usize = 100;
const MAX_DESCRIPTION_KEPT: usize = 500;
/// The most of a title its branch's name takes.
const MAX_SLUG_LENGTH: usize = 40;
/// How long asking its reviewers may keep the answer about an open pull request waiting.
const REVIEWERS_TIME: Duration = Duration::from_secs(10);

const REPOSITORY_ID: &str = "repositoryId";

/// The fields both take beside their own.
fn schema(own: &[(&str, &str)], repository: &str, required: &[&str]) -> Value {
    let words = |description: &str| json!({ "type": "string", "description": description });
    let mut properties: Map<String, Value> = own
        .iter()
        .map(|(name, description)| ((*name).to_string(), words(description)))
        .collect();
    properties.insert("changes".to_string(), changes_schema());
    properties.insert(REPOSITORY_ID.to_string(), words(repository));
    json!({ "type": "object", "properties": properties, "required": required })
}

/// Commits files to a branch that is there.
#[derive(Debug)]
pub(crate) struct CommitCodeToBranch;

#[async_trait]
impl SetupAction for CommitCodeToBranch {
    fn name(&self) -> &'static str {
        ChangeKind::Commit.action()
    }

    fn description(&self) -> &'static str {
        "Commit file changes to an EXISTING branch of a connected repository on GitHub, GitLab, Forgejo or Gitea. Never commits to the default or a protected branch: those are refused. Use this only when the user names a branch to commit onto; otherwise prefer open_code_pull_request. Read each file on that branch first, with read_code_file and branchName: content replaces the whole file."
    }

    fn input_schema(&self) -> Value {
        schema(
            &[
                (
                    "branchName",
                    "The existing branch to commit onto. Must not be the default branch or a protected branch.",
                ),
                ("commitMessage", "A concise, conventional commit message."),
            ],
            "Which repository, from list_code_repositories. Optional when the project has exactly one connected repository.",
            &["branchName", "commitMessage", "changes"],
        )
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![update_permissions("CodeRepository")]
    }

    fn products(&self) -> &'static [ProductKey] {
        &[ProductKey::Code]
    }

    fn plan_order(&self) -> u32 {
        u32::MAX
    }

    fn is_setup_action(&self) -> bool {
        false
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        let files = args
            .get("changes")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let branch = arg_string(args, "branchName").map_or_else(|| term(A_BRANCH), text);
        Sentence::counting(COMMIT_FILES, count(files), vec![("branch", branch)])
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        proposal::prepare(ChangeKind::Commit, args, ctx).await
    }

    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        proposal::check(ChangeKind::Commit, args, ctx).await
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        let (args, ctx) = (args.clone(), ctx.clone());
        finish(async move { commit(installed()?, &args, &ctx).await }).await
    }
}

/// Opens a pull request (a merge request on GitLab) from a new branch.
#[derive(Debug)]
pub(crate) struct OpenCodePullRequest;

#[async_trait]
impl SetupAction for OpenCodePullRequest {
    fn name(&self) -> &'static str {
        ChangeKind::PullRequest.action()
    }

    fn description(&self) -> &'static str {
        "Propose a code change: creates a new branch off the default branch, commits the changes, and opens a pull request (a merge request on GitLab), ready for review, for a human to review and merge. Works in repositories on GitHub, GitLab, Forgejo and Gitea. This is the safe, preferred way to change code from chat: it never writes to the default branch and never merges. Read each file on the default branch with read_code_file first: content replaces the whole file."
    }

    fn input_schema(&self) -> Value {
        schema(
            &[
                (
                    "title",
                    "The pull request title: a short summary of the fix.",
                ),
                (
                    "description",
                    "The pull request body. Explain what broke, the evidence (cite the exception/logs you used), and why this change fixes it.",
                ),
                (
                    "commitMessage",
                    "Commit message. Defaults to the title when omitted.",
                ),
            ],
            "Which repository, from list_code_repositories or find_code_for_exception. Optional when the project has exactly one connected repository.",
            &["title", "description", "changes"],
        )
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![update_permissions("CodeRepository")]
    }

    fn products(&self) -> &'static [ProductKey] {
        &[ProductKey::Code]
    }

    fn plan_order(&self) -> u32 {
        u32::MAX
    }

    fn is_setup_action(&self) -> bool {
        false
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        let title = arg_string(args, "title").map_or_else(|| term(UNTITLED), text);
        Sentence::of(OPEN_PULL_REQUEST, vec![("title", title)])
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        proposal::prepare(ChangeKind::PullRequest, args, ctx).await
    }

    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        proposal::check(ChangeKind::PullRequest, args, ctx).await
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        let (args, ctx) = (args.clone(), ctx.clone());
        finish(async move { open_pull_request(installed()?, &args, &ctx).await }).await
    }
}

fn count(files: usize) -> i64 {
    i64::try_from(files).unwrap_or(i64::MAX)
}

/// Makes a change to its end, also where its answer no longer waits for it: a pull request that
/// was opened is always recorded, for the cap to count it.
async fn finish(
    made: impl Future<Output = Result<ActionResult, ActionFailure>> + Send + 'static,
) -> Result<ActionResult, ActionFailure> {
    ou_runtime::requests::spawn(made)
        .await
        .unwrap_or_else(|stopped| Err(ActionFailure::Failed(stopped.to_string())))
}

/// Asks the project's policies whether the approved `change` may be written to `written_to`.
async fn hold_to_policies(
    part: &CodeChanges,
    ctx: &SetupActionContext,
    change: &AskedChange<'_>,
    written_to: &str,
) -> Result<(), ActionFailure> {
    match not_allowed(&part.policy, ctx, change, written_to, true).await {
        Some(refused) => Err(ActionFailure::NotAuthorized(refused.why)),
        None => Ok(()),
    }
}

async fn commit(
    part: &CodeChanges,
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ActionResult, ActionFailure> {
    let change = AskedChange::open(ChangeKind::Commit, part, args, ctx).await?;
    let branch = change.branch.clone();
    hold_to_policies(part, ctx, &change, &branch).await?;
    let mut approved = ApprovedChange::hold(change, args, ctx).await?;
    let made = approved.commit(&branch).await?;
    let files = &approved.change.files;
    let short_sha: String = made.commit_sha.chars().take(7).collect();
    Ok(ActionResult {
        text_for_llm: [
            format!(
                "Committed {} file(s) to branch {branch} of {}.",
                files.len(),
                approved.change.repository.full_name()
            ),
            format!("commitSha: {}", made.commit_sha),
            format!("commitUrl: {}", made.html_url),
            format!("files:\n{}", listed(files)),
            format!("This commit is NOT merged and NOT on the default branch. Tell the user it is on {branch} and still needs review."),
        ]
        .join("\n"),
        row_count: files.len(),
        citation: Sentence::of(
            COMMIT_CITED,
            vec![
                ("sha", text(short_sha)),
                ("branch", text(branch.clone())),
                (
                    "files",
                    SentenceValue::List(vec![Sentence::counting(
                        FILES,
                        count(files.len()),
                        Vec::new(),
                    )]),
                ),
            ],
        ),
        citation_target: None,
        card: None,
        record_seen: Some(approved.seen(&branch, &made.commit_sha)),
    })
}

async fn open_pull_request(
    part: &CodeChanges,
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ActionResult, ActionFailure> {
    let change = AskedChange::open(ChangeKind::PullRequest, part, args, ctx).await?;
    let words = change.words.clone();
    let carried = carried_by_pull_request(ctx, &words.title, &words.description)
        .await
        .map_err(|error| {
            tracing::error!(project_id = %ctx.project_id, "What a pull request carries was not read: {error}");
            ActionFailure::Failed(CARRIED_NOT_READ.to_string())
        })?;
    let head = new_branch_name(&words.title);
    let base = change.branch.clone();
    let name = change.repository.full_name();
    hold_to_policies(part, ctx, &change, &head).await?;
    let mut approved = ApprovedChange::hold(change, args, ctx).await?;
    // It starts as the base is now: what was pushed there since the files were read is on it
    // too, and the commit is refused rather than undo it.
    let is_new = approved
        .change
        .writer
        .create_branch(&head, &base)
        .await
        .map_err(ActionFailure::Failed)?;
    if !is_new {
        return Err(ActionFailure::BadData(format!(
            "Branch {head} already exists in {name}. Try again: a fresh branch name will be generated."
        )));
    }
    let made = approved.commit(&head).await?;
    let note = approved.note_for_reviewer();
    let body = [
        Some(format!("{}\n\n---\n{PROPOSED_BY}", words.description)),
        note,
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n\n");
    let seen = approved.seen(&head, &made.commit_sha);
    let AskedChange {
        files,
        repository,
        mut writer,
        ..
    } = approved.change;
    let opened = writer
        .open_pull_request(&base, &head, &words.title, &body)
        .await
        .map_err(ActionFailure::Failed)?;
    let is_merge_request = repository.hosted_at == CodeRepositoryType::GitLab;
    let label = format!(
        "{}{}",
        if is_merge_request { '!' } else { '#' },
        opened.number
    );
    let what = format!("{} {label} on {name}", writer.pull_request_term());
    let row = record(
        ctx,
        &repository,
        [&words.title, &words.description, &head, &base],
        &opened,
        &carried,
    );
    create(ctx, row).await.map_err(|error| {
        tracing::error!(project_id = %ctx.project_id, "The {what} was opened, and is not recorded: {error}");
        // Another one would only say the same again.
        ActionFailure::Conflict(format!(
            "The {what} was opened, but OneUptime could not record it. Do not open it again. Give the user its link: {}",
            opened.html_url
        ))
    })?;
    let paths: Vec<String> = files.iter().map(|file| file.file_path.clone()).collect();
    let asked = writer.ask_code_owners(NewPullRequest {
        number: opened.number,
        base_ref_name: &base,
        changed_files: &paths,
    });
    let asked = tokio::time::timeout(REVIEWERS_TIME, asked)
        .await
        .unwrap_or_default();
    let owner = repository.organization_name.as_deref().unwrap_or_default();
    let reviewers: Vec<String> = asked
        .reviewers
        .iter()
        .map(|person| format!("@{person}"))
        .chain(
            asked
                .team_reviewers
                .iter()
                .map(|team| format!("@{owner}/{team}")),
        )
        .collect();
    let mut told = vec![
        format!("Opened {what}, ready for review."),
        format!("url: {}", opened.html_url),
        format!("branch: {head} → {base}"),
        format!("files:\n{}", listed(&files)),
    ];
    if !reviewers.is_empty() {
        told.push(format!("requestedReviewers: {}", reviewers.join(", ")));
    }
    told.push(
        "It is NOT merged. Give the user the link and say it needs their review.".to_string(),
    );
    let cited = match is_merge_request {
        true => MERGE_REQUEST_CITED,
        false => PULL_REQUEST_CITED,
    };
    Ok(ActionResult {
        text_for_llm: told.join("\n"),
        row_count: files.len(),
        citation: Sentence::of(
            cited,
            vec![("number", text(label)), ("title", text(words.title))],
        ),
        citation_target: None,
        card: None,
        record_seen: Some(seen),
    })
}

/// A branch's name that is plainly a machine's, and one git takes (`buildAiBranchName`).
fn new_branch_name(title: &str) -> String {
    let mut slug = String::new();
    for part in title
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
    {
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(part);
    }
    // Ascii alone, so a byte is a character.
    slug.truncate(MAX_SLUG_LENGTH);
    let slug = match slug.trim_end_matches('-') {
        "" => "change",
        slug => slug,
    };
    let id = Uuid::new_v4().simple().to_string();
    format!("{AI_BRANCH_PREFIX}/{slug}-{}", &id[..8])
}

/// OneUptime's own record of the pull request, which the repository's cap counts and the sync
/// of open pull requests keeps current; who may read it goes by the records it `carried`.
/// `words`: its title, its description, its branch and the branch it goes into.
fn record(
    ctx: &SetupActionContext,
    repository: &CodeToolRepository,
    [title, description, head, base]: [&str; 4],
    opened: &CodeHostOpenedPullRequest,
    carried: &CarriedRecords,
) -> Map<String, Value> {
    let kept = |text: &str, most: usize| text.chars().take(most).collect::<String>();
    let mut row = Map::from_iter([
        ("projectId".to_string(), json!(ctx.project_id)),
        ("codeRepositoryId".to_string(), json!(repository.id)),
        ("title".to_string(), json!(kept(title, MAX_TITLE_KEPT))),
        (
            "description".to_string(),
            json!(kept(description, MAX_DESCRIPTION_KEPT)),
        ),
        ("pullRequestId".to_string(), json!(opened.id)),
        ("pullRequestNumber".to_string(), json!(opened.number)),
        ("pullRequestState".to_string(), json!(opened.state.as_str())),
        ("headRefName".to_string(), json!(head)),
        ("baseRefName".to_string(), json!(base)),
        (
            "repoOrganizationName".to_string(),
            json!(repository.organization_name),
        ),
        (
            "repoName".to_string(),
            json!(kept(
                repository.repository_name.as_deref().unwrap_or_default(),
                MAX_TITLE_KEPT
            )),
        ),
        ("pullRequestUrl".to_string(), json!(opened.html_url)),
    ]);
    if let Some(user_id) = ctx.user_id() {
        row.insert("createdByUserId".to_string(), json!(user_id));
    }
    for (column, ids) in [
        ("carriedIncidentIds", &carried.incidents),
        ("carriedAlertIds", &carried.alerts),
    ] {
        if !ids.is_empty() {
            row.insert(column.to_string(), json!(ids));
        }
    }
    row
}

/// Writes the record as OneUptime itself: nobody is given the right to create one, and what the
/// person may do was held to before anything was written.
async fn create(ctx: &SetupActionContext, row: Map<String, Value>) -> Result<(), DbError> {
    let table = find_table("AIAgentTaskPullRequest").ok_or_else(|| {
        DbError::Database("AIAgentTaskPullRequest table is not registered".to_string())
    })?;
    let create = CreateBy::new(row, InteractionProps::root());
    ctx.service.create_with(table, create).await?;
    Ok(())
}
