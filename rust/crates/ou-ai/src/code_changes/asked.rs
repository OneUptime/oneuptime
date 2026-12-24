//! What a call of either action asks for, read whole, and where it is written: a repository the
//! person who asked may change in OneUptime, and a branch that is never its default one, nor one
//! its host protects - by the host's own answer, never by the copy OneUptime keeps (Node's
//! `assertMayChangeRepository`, `openWriter` and `assertBranchIsWritable`).

use ou_code_host::hosts::writes::CodeHostFileWrite;
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::find_table;
use serde_json::{json, Map, Value};

use super::changes::read_changes;
use super::seen::normalize_branch_name;
use super::words::ChangeKind;
use super::CodeChanges;
use crate::change_code::CodeToolRepository;
use crate::code_fix::pull_request_opener::{
    GITHUB_APP_NOT_CONFIGURED_MESSAGE, GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE,
};
use crate::code_fix::telemetry_ai_routing::open_pull_request_cap;
use crate::code_reads::{target_repository, CodeReadError};
use crate::code_task::writer::{NotOpened, RepositoryWriter, WrittenRepository};
use crate::pipelines::OpenPullRequestCap;
use crate::setup_actions::{ActionFailure, SetupActionContext};
use crate::tool_serialize::arg_string;

/// The words a call gives its change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ChangeWords {
    pub(super) commit_message: String,
    /// A pull request's; empty for a commit, as its description is.
    pub(super) title: String,
    pub(super) description: String,
}

impl ChangeWords {
    fn read(kind: ChangeKind, args: &Map<String, Value>) -> Result<Self, String> {
        let message = arg_string(args, "commitMessage");
        match kind {
            ChangeKind::Commit => Ok(Self {
                commit_message: message.ok_or("commitMessage is required.")?.to_string(),
                ..Self::default()
            }),
            ChangeKind::PullRequest => {
                let title = arg_string(args, "title").ok_or("title is required.")?;
                let description = arg_string(args, "description").ok_or(
                    "description is required: explain the change and cite the evidence for it.",
                )?;
                Ok(Self {
                    commit_message: message.unwrap_or(title).to_string(),
                    title: title.to_string(),
                    description: description.to_string(),
                })
            }
        }
    }
}

/// The branch a commit names.
fn branch_named(args: &Map<String, Value>) -> Option<String> {
    arg_string(args, "branchName")
        .map(normalize_branch_name)
        .filter(|name| !name.is_empty())
}

/// A change a call asks for, with its repository opened for writing: every rule but the
/// project's policies lets it be made.
pub(super) struct AskedChange<'a> {
    pub(super) kind: ChangeKind,
    pub(super) words: ChangeWords,
    pub(super) files: Vec<CodeHostFileWrite>,
    pub(super) repository: CodeToolRepository,
    pub(super) writer: RepositoryWriter<'a>,
    /// The repository's default branch.
    pub(super) default_branch: String,
    /// The branch the files are read on: the one committed to, or the default one, which a pull
    /// request starts from and goes into.
    pub(super) branch: String,
}

impl<'a> AskedChange<'a> {
    /// Reads what `args` asks for, and opens its repository.
    pub(super) async fn open(
        kind: ChangeKind,
        part: &'a CodeChanges,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<Self, ActionFailure> {
        let named = branch_named(args);
        if kind == ChangeKind::Commit && named.is_none() {
            return Err(ActionFailure::BadData(
                "branchName is required.".to_string(),
            ));
        }
        let words = ChangeWords::read(kind, args).map_err(ActionFailure::BadData)?;
        let files = read_changes(args).map_err(ActionFailure::BadData)?;
        let repository = repository_to_change(part, args, ctx).await?;
        if kind == ChangeKind::PullRequest {
            hold_to_cap(&repository, ctx).await?;
        }
        let mut writer = open_writer(part, &repository, ctx).await?;
        let default_branch = writer
            .default_branch_name()
            .await
            .map_err(ActionFailure::Failed)?;
        if default_branch.is_empty() {
            return Err(ActionFailure::BadData(format!(
                "Could not determine the default branch of {}.",
                repository.full_name()
            )));
        }
        let branch = match (kind, named) {
            (ChangeKind::Commit, Some(named)) => {
                assert_writable(&mut writer, &repository, &default_branch, &named).await?;
                named
            }
            _ => default_branch.clone(),
        };
        Ok(Self {
            kind,
            words,
            files,
            repository,
            writer,
            default_branch,
            branch,
        })
    }

    /// The paths of its files, in their order.
    pub(super) fn file_paths(&self) -> Vec<String> {
        self.files
            .iter()
            .map(|file| file.file_path.clone())
            .collect()
    }
}

/// The repository a call names, or the project's only one, once the person may change it.
/// Reading a repository is not enough to have code written to it: their labels and their teams'
/// blocks hold as they hold an update of its row.
async fn repository_to_change(
    part: &CodeChanges,
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<CodeToolRepository, ActionFailure> {
    let readers = &part.readers;
    let repository = target_repository(&ctx.service, readers, ctx.project_id, &ctx.props, args)
        .await
        .map_err(|error| match error {
            CodeReadError::BadData(message) => ActionFailure::BadData(message),
            CodeReadError::Db(error) => error.into(),
        })?;
    let table = find_table("CodeRepository")
        .ok_or_else(|| ActionFailure::Failed("CodeRepository table is not registered".into()))?;
    let select = Map::from_iter([("_id".to_string(), json!(true))]);
    let changeable = ctx
        .service
        .find_one_updatable_by_id(table, repository.id, &select, &ctx.props)
        .await?;
    if changeable.is_none() {
        return Err(ActionFailure::NotAuthorized(format!(
            "You do not have permission to change the repository {} in OneUptime, so chat cannot write code to it for you.",
            repository.full_name()
        )));
    }
    Ok(repository)
}

/// Refuses one more pull request while the repository has as many open ones of OneUptime AI's as
/// its cap allows: a chat's count with the ones its fixes opened.
async fn hold_to_cap(
    repository: &CodeToolRepository,
    ctx: &SetupActionContext,
) -> Result<(), ActionFailure> {
    match open_pull_request_cap(&ctx.pool, repository.id).await? {
        Some(cap) if !cap.allowed => Err(ActionFailure::BadData(
            OpenPullRequestCap::describe_rejection(&cap, &repository.full_name()),
        )),
        _ => Ok(()),
    }
}

/// Opens the repository for writing, as OneUptime itself: its GitHub App, or the repository's
/// connection.
async fn open_writer<'a>(
    part: &'a CodeChanges,
    repository: &CodeToolRepository,
    ctx: &SetupActionContext,
) -> Result<RepositoryWriter<'a>, ActionFailure> {
    let kind = repository.hosted_at;
    let opened = part
        .readers
        .writer(
            ctx.project_id,
            WrittenRepository {
                id: repository.id,
                kind,
                organization_name: repository.organization_name.as_deref(),
                repository_name: repository.repository_name.as_deref(),
                installation_id: repository.github_app_installation_id.as_deref(),
            },
        )
        .await;
    opened.map_err(|why| match why {
        NotOpened::Failed(why) => ActionFailure::Failed(why),
        NotOpened::NotReached if kind != CodeRepositoryType::GitHub => {
            ActionFailure::BadData(format!(
                "{}'s connection to {} does not work now, so chat cannot write to it. Replace its access token on the repository's Settings page in Code.",
                repository.full_name(),
                kind.as_str()
            ))
        }
        NotOpened::NotReached => ActionFailure::BadData(
            match part.readers.github_app() {
                Some(_) => GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE,
                None => GITHUB_APP_NOT_CONFIGURED_MESSAGE,
            }
            .to_string(),
        ),
    })
}

/// Refuses a commit to a branch that is not there, is the default one, or is protected: what a
/// chat writes is merged by a person.
async fn assert_writable(
    writer: &mut RepositoryWriter<'_>,
    repository: &CodeToolRepository,
    default_branch: &str,
    branch_name: &str,
) -> Result<(), ActionFailure> {
    let name = repository.full_name();
    if branch_name.to_lowercase() == default_branch.to_lowercase() {
        return Err(ActionFailure::BadData(format!(
            "\"{branch_name}\" is the default branch of {name}, and chat may never commit to it. Use open_code_pull_request instead so a human reviews the change before it lands."
        )));
    }
    let branch = writer
        .branch(branch_name)
        .await
        .map_err(ActionFailure::Failed)?
        .ok_or_else(|| {
            ActionFailure::BadData(format!(
                "Branch \"{branch_name}\" does not exist in {name}. Use open_code_pull_request to create a new branch, or name an existing one."
            ))
        })?;
    if branch.is_protected {
        return Err(ActionFailure::BadData(format!(
            "Branch \"{branch_name}\" is protected in {name}, so chat may not commit to it. Use open_code_pull_request instead."
        )));
    }
    Ok(())
}
