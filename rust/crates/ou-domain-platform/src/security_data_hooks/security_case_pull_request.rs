//! `SecurityCasePullRequest` model hooks (`SecurityCasePullRequestService.ts`, #10604): a pull
//! request a person links to a security case as its fix. A link is kept only when OneUptime can
//! follow it - a pull request's page on a repository the project connected under Code, that the
//! person may read, through a connection that reads its pull requests, not linked to the case
//! already and not closed without merging - with what OneUptime read of it. Anything else is
//! refused saying why and what to do. What is linked and taken off is on the case's timeline,
//! and the case's steps are checked at once.

use super::common::{date_text, id_of, now, object, select, table, text_of, SecurityDataHookDeps};
use super::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem, EVENT_RESPONSE_ACTION,
};
use super::security_case_lines as lines;
use super::security_case_step_checks::request_check;
use super::security_case_task::changed;
use async_trait::async_trait;
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::linked_pull_requests::{
    LinkedPullRequestReadProblem, LinkedPullRequestState, LinkedRepository,
};
use ou_code_host::pull_request_link::{
    is_repository_of_link, parse_pull_request_link, pull_request_link_name,
    repository_page_address, PullRequestLink,
};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, PgRow, PgService,
};
use ou_model_hooks::feed::GRAY_500;
use serde_json::{json, Value};
use uuid::Uuid;

/// `Indigo500`: the colour of a linked pull request's line.
pub const INDIGO_500: &str = "#6366f1";

/// The most pull requests one case holds: a fix is one or two, never a list
/// (`SECURITY_CASE_PULL_REQUESTS_MAX`).
pub const SECURITY_CASE_PULL_REQUESTS_MAX: u64 = 10;

/// The most repositories of a project a link is matched against (`LIMIT_PER_PROJECT`).
const REPOSITORIES_READ: u32 = 10_000;

const SECURITY_CASE_KEYS: [&str; 2] = ["securityCaseId", "securityCase"];
const CODE_REPOSITORY_KEYS: [&str; 2] = ["codeRepositoryId", "codeRepository"];

/// `PULL_REQUEST_LINK_NOT_AN_ADDRESS`.
pub const NOT_AN_ADDRESS: &str = "Paste the address of a pull request as its page shows it, like https://github.com/acme/search/pull/482.";
/// `PULL_REQUEST_LINK_TOO_MANY`.
pub const TOO_MANY: &str =
    "This case has 10 pull requests linked already. Take one off before you link another.";
/// `PULL_REQUEST_LINK_CASE_NOT_FOUND`.
pub const CASE_NOT_FOUND: &str = "This security case does not exist, or you cannot read it.";

/// `PULL_REQUEST_LINK_NOT_CONNECTED`, of `repository` (`owner/name`). Node's went on to say
/// OneUptime follows the pull requests "to their deploy", which this server does not do yet.
pub fn not_connected(repository: &str) -> String {
    format!("{repository} is not connected to this project. Connect it under Code, so OneUptime can follow its pull requests.")
}

/// `PULL_REQUEST_LINK_REPOSITORY_NOT_READABLE`, of `repository`.
pub fn repository_not_readable(repository: &str) -> String {
    format!("You cannot read {repository} in OneUptime, so you cannot link its pull requests. Ask someone who can.")
}

/// `PULL_REQUEST_LINK_NOT_FOLLOWED`, of `repository`.
pub fn not_followed(repository: &str) -> String {
    format!("OneUptime cannot read the pull requests of {repository}: it has no pull requests of its own there, or its connection is not working. Check it under Code.")
}

/// `PULL_REQUEST_LINK_NOT_FOUND`, of `pull_request` (`owner/name#number`).
pub fn not_found(pull_request: &str) -> String {
    format!("{pull_request} does not exist, or the repository's connection cannot see it.")
}

/// `PULL_REQUEST_LINK_CLOSED`, of `pull_request`.
pub fn closed(pull_request: &str) -> String {
    format!("{pull_request} was closed without merging, so it is no fix to follow.")
}

/// `PULL_REQUEST_LINK_ALREADY_LINKED`, of `pull_request`.
pub fn already_linked(pull_request: &str) -> String {
    format!("{pull_request} is linked to this case already.")
}

/// `PULL_REQUEST_LINK_READ_FAILED`, of `pull_request`.
pub fn read_failed(pull_request: &str) -> String {
    format!("OneUptime could not read {pull_request} just now. Try again in a minute.")
}

fn refuse(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// What a link's write carries to its success: the address it was read as.
struct Linked(PullRequestLink);

/// The links a delete takes off their cases.
struct Unlinked(Vec<PgRow>);

/// What the link's address is, as a write sends it: text, or Node's `URL` on the wire.
fn address_of(data: &PgRow) -> Option<&str> {
    match data.get("pullRequestUrl") {
        Some(Value::Object(wire)) => wire.get("value").and_then(Value::as_str),
        value => value.and_then(Value::as_str),
    }
}

/// Model hooks for `SecurityCasePullRequest` (`SecurityCasePullRequestService`).
#[derive(Debug, Clone, Default)]
pub struct SecurityCasePullRequestHooks {
    deps: SecurityDataHookDeps,
}

impl SecurityCasePullRequestHooks {
    /// The hooks, reaching `deps`: the linked pull requests' reader among them.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }

    /// How many links match `query`, read as OneUptime itself.
    async fn count(
        service: &PgService,
        query: serde_json::Map<String, Value>,
    ) -> Result<u64, DbError> {
        Ok(service
            .count_by(
                table("SecurityCasePullRequest")?,
                query,
                None,
                &InteractionProps::root(),
                false,
            )
            .await?
            .count)
    }

    /// The repository the project connected under Code that `link` is in
    /// (`LinkedPullRequestReader.findRepository`).
    async fn find_repository(
        service: &PgService,
        project_id: &str,
        link: &PullRequestLink,
    ) -> Result<Option<LinkedRepository>, DbError> {
        let found = service
            .find_by(
                table("CodeRepository")?,
                object([("projectId", json!(project_id))]),
                Some(&select(&[
                    "_id",
                    "projectId",
                    "repositoryHostedAt",
                    "organizationName",
                    "repositoryName",
                    "repositoryUrl",
                    "gitHubAppInstallationId",
                ])),
                None,
                0,
                REPOSITORIES_READ,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let url_of = |row: &PgRow| match row.get("repositoryUrl") {
            Some(Value::Object(wire)) => wire
                .get("value")
                .and_then(Value::as_str)
                .map(str::to_string),
            value => value.and_then(Value::as_str).map(str::to_string),
        };
        Ok(found.rows.iter().find_map(|row| {
            let page = repository_page_address(
                url_of(row).as_deref(),
                text_of(row, "repositoryHostedAt"),
                text_of(row, "organizationName"),
                text_of(row, "repositoryName"),
            );
            if !is_repository_of_link(&page, link) {
                return None;
            }
            Some(LinkedRepository {
                id: id_of(row, "_id").and_then(|id| Uuid::parse_str(&id).ok())?,
                project_id: id_of(row, "projectId").and_then(|id| Uuid::parse_str(&id).ok())?,
                kind: CodeRepositoryType::read(text_of(row, "repositoryHostedAt")),
                organization_name: text_of(row, "organizationName").map(str::to_string),
                repository_name: text_of(row, "repositoryName").map(str::to_string),
                github_app_installation_id: text_of(row, "gitHubAppInstallationId")
                    .map(str::to_string),
            })
        }))
    }

    /// Whether the person may read the repository `repository_id` in OneUptime, as they read
    /// it on Code's pages: a read that fails counts as not.
    async fn may_read(
        service: &PgService,
        props: &InteractionProps,
        project_id: &str,
        repository_id: &Uuid,
    ) -> bool {
        let Ok(table) = table("CodeRepository") else {
            return false;
        };
        service
            .find_by(
                table,
                object([
                    ("_id", json!(repository_id.to_string())),
                    ("projectId", json!(project_id)),
                ]),
                Some(&select(&["_id"])),
                None,
                0,
                1,
                props,
                false,
            )
            .await
            .is_ok_and(|found| !found.rows.is_empty())
    }

    /// The pull request `link` names, as its repository's reader answers
    /// (`LinkedPullRequestReader.readState`), refused in the person's words where it cannot be
    /// read.
    async fn read_state(
        &self,
        repository: &LinkedRepository,
        link: &PullRequestLink,
        case_id: &str,
    ) -> Result<LinkedPullRequestState, DbError> {
        let repository_name = format!("{}/{}", link.owner, link.repository);
        let name = link.name();
        let Some(reader) = &self.deps.linked_pull_requests else {
            return Err(refuse(not_followed(&repository_name)));
        };
        match reader.read_state(repository, link.number).await {
            Ok(read) => Ok(read),
            Err(LinkedPullRequestReadProblem::NotFollowed) => {
                Err(refuse(not_followed(&repository_name)))
            }
            Err(LinkedPullRequestReadProblem::NotFound) => Err(refuse(not_found(&name))),
            Err(LinkedPullRequestReadProblem::ReadFailed(reason)) => {
                tracing::error!(
                    "SecurityCasePullRequestService: could not read {name} for case {case_id}: {reason}"
                );
                Err(refuse(read_failed(&name)))
            }
        }
    }
}

#[async_trait]
impl ModelHooks for SecurityCasePullRequestHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = id_of(&create_by.data, "projectId").or_else(|| {
            create_by
                .props
                .tenant_id
                .clone()
                .filter(|tenant| !tenant.is_empty())
        });
        let case_id = relation_id::read_into_id_column(
            &mut create_by.data,
            &SECURITY_CASE_KEYS,
            "Security Case",
        )?;
        let (Some(project_id), Some(case_id)) = (project_id, case_id) else {
            return Err(refuse(CASE_NOT_FOUND));
        };
        let case = ctx
            .service
            .find_by(
                table("SecurityCase")?,
                object([("_id", json!(case_id)), ("projectId", json!(project_id))]),
                Some(&select(&["_id"])),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        if case.rows.is_empty() {
            return Err(refuse(CASE_NOT_FOUND));
        }
        let linked = Self::count(
            ctx.service,
            object([
                ("projectId", json!(project_id)),
                ("securityCaseId", json!(case_id)),
            ]),
        )
        .await?;
        if linked >= SECURITY_CASE_PULL_REQUESTS_MAX {
            return Err(refuse(TOO_MANY));
        }
        let Some(link) = parse_pull_request_link(address_of(&create_by.data)) else {
            return Err(refuse(NOT_AN_ADDRESS));
        };
        let name = link.name();
        let repository_name = format!("{}/{}", link.owner, link.repository);
        let Some(repository) = Self::find_repository(ctx.service, &project_id, &link).await? else {
            return Err(refuse(not_connected(&repository_name)));
        };
        let props = &create_by.props;
        if !props.is_root
            && !props.is_master_admin
            && !Self::may_read(ctx.service, props, &project_id, &repository.id).await
        {
            return Err(refuse(repository_not_readable(&repository_name)));
        }
        let already = Self::count(
            ctx.service,
            object([
                ("projectId", json!(project_id)),
                ("securityCaseId", json!(case_id)),
                ("codeRepositoryId", json!(repository.id.to_string())),
                ("pullRequestNumber", json!(link.number)),
            ]),
        )
        .await?;
        if already > 0 {
            return Err(refuse(already_linked(&name)));
        }
        let read = self.read_state(&repository, &link, &case_id).await?;
        if read.state == PullRequestState::Closed {
            return Err(refuse(closed(&name)));
        }

        let data = &mut create_by.data;
        data.insert("projectId".to_string(), json!(project_id));
        data.insert("pullRequestUrl".to_string(), json!(link.url));
        let repository_id = repository.id.to_string();
        relation_id::stamp(data, &CODE_REPOSITORY_KEYS, Some(repository_id.as_str()));
        data.insert("pullRequestNumber".to_string(), json!(link.number));
        let organization = repository
            .organization_name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| link.owner.clone());
        let repository_own_name = repository
            .repository_name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| link.repository.clone());
        data.insert("repoOrganizationName".to_string(), json!(organization));
        data.insert("repoName".to_string(), json!(repository_own_name));
        data.insert("pullRequestState".to_string(), json!(read.state.as_str()));
        let at = now();
        data.insert("followedAt".to_string(), json!(date_text(at)));
        if read.state == PullRequestState::Merged {
            data.insert(
                "mergedAt".to_string(),
                json!(date_text(read.merged_at.unwrap_or(at))),
            );
            if let Some(sha) = read.merge_commit_sha.filter(|sha| !sha.is_empty()) {
                data.insert("mergeCommitSha".to_string(), json!(sha));
            }
        }
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(Linked(link)),
        ))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let (Some(project_id), Some(case_id)) = (
            id_of(&created, "projectId"),
            id_of(&created, "securityCaseId"),
        ) else {
            return Ok(created);
        };
        if let Some(Linked(link)) = on_create.carry_forward.take::<Linked>() {
            let author = id_of(&created, "createdByUserId")
                .or_else(|| on_create.create_by.props.user_id.clone());
            let line = lines::pull_request_linked(&link.name(), &link.url);
            create_security_case_feed_item(
                ctx.service,
                &SecurityCaseFeedItem {
                    project_id: &project_id,
                    security_case_id: &case_id,
                    feed_info_in_markdown: &line,
                    event_type: EVENT_RESPONSE_ACTION,
                    more_information_in_markdown: None,
                    display_color: Some(INDIGO_500),
                    user_id: author.as_deref(),
                    posted_at: None,
                },
            )
            .await;
        }
        // Node matched a merged link to its deploy at once here
        // (`SecurityCasePullRequestFollower.followById`): deploys are not matched on this server
        // yet, as its register entry says.
        request_check(self.deps.postgres.as_ref(), &project_id, &case_id).await;
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select(&[
                    "_id",
                    "projectId",
                    "securityCaseId",
                    "repoOrganizationName",
                    "repoName",
                    "pullRequestNumber",
                ]),
            )
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(Unlinked(rows)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(Unlinked(rows)) = on_delete.carry_forward.take::<Unlinked>() else {
            return Ok(());
        };
        let author = on_delete.delete_by.props.user_id.clone();
        for (row, _) in changed(&rows, deleted_ids) {
            let (Some(project_id), Some(case_id)) =
                (id_of(row, "projectId"), id_of(row, "securityCaseId"))
            else {
                continue;
            };
            let name = pull_request_link_name(
                text_of(row, "repoOrganizationName").unwrap_or_default(),
                text_of(row, "repoName").unwrap_or_default(),
                row.get("pullRequestNumber")
                    .and_then(Value::as_i64)
                    .unwrap_or_default(),
            );
            let line = lines::pull_request_unlinked(&name);
            create_security_case_feed_item(
                ctx.service,
                &SecurityCaseFeedItem {
                    project_id: &project_id,
                    security_case_id: &case_id,
                    feed_info_in_markdown: &line,
                    event_type: EVENT_RESPONSE_ACTION,
                    more_information_in_markdown: None,
                    display_color: Some(GRAY_500),
                    user_id: author.as_deref(),
                    posted_at: None,
                },
            )
            .await;
            request_check(self.deps.postgres.as_ref(), &project_id, &case_id).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_links_address_is_read_as_text_or_as_nodes_url() {
        let text: PgRow = serde_json::from_value(json!({
            "pullRequestUrl": "https://github.com/acme/search/pull/1"
        }))
        .unwrap_or_default();
        let wire: PgRow = serde_json::from_value(json!({
            "pullRequestUrl": {"_type": "URL", "value": "https://github.com/acme/search/pull/2"}
        }))
        .unwrap_or_default();
        assert_eq!(
            address_of(&text),
            Some("https://github.com/acme/search/pull/1")
        );
        assert_eq!(
            address_of(&wire),
            Some("https://github.com/acme/search/pull/2")
        );
        assert_eq!(address_of(&PgRow::new()), None);
    }

    #[test]
    fn refusals_name_the_repository_or_the_pull_request() {
        assert_eq!(
            not_connected("acme/search"),
            "acme/search is not connected to this project. Connect it under Code, so OneUptime can follow its pull requests."
        );
        assert_eq!(
            closed("acme/search#4"),
            "acme/search#4 was closed without merging, so it is no fix to follow."
        );
        assert_eq!(
            already_linked("acme/search#4"),
            "acme/search#4 is linked to this case already."
        );
    }
}
