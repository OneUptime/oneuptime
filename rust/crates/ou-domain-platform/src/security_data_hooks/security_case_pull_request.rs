//! `SecurityCasePullRequest` model hooks (`SecurityCasePullRequestService.ts`, #10604): a pull
//! request a person links to a security case as its fix. A link is kept only when OneUptime can
//! follow it - a pull request's page on a repository the project connected under Code, that the
//! person may read, through a connection that reads its pull requests, not linked to the case
//! already and not closed without merging - with what OneUptime read of it. Anything else is
//! refused saying why and what to do ([`super::pull_request_links`], shared with a Data Security
//! issue's links). What is linked and taken off is on the case's timeline, and the case's steps
//! are checked at once.

use super::common::{date_text, id_of, now, object, select, table, text_of, SecurityDataHookDeps};
use super::pull_request_links::{self as shared, address_of, refuse};
use super::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem, EVENT_RESPONSE_ACTION,
};
use super::security_case_lines as lines;
use super::security_case_step_checks::request_check;
use super::security_case_task::changed;
use crate::security_case_pull_request_follower::SecurityCasePullRequestFollower;
use async_trait::async_trait;
use ou_code_host::pull_request_link::{
    parse_pull_request_link, pull_request_link_name, PullRequestLink,
};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, PgRow, PgService,
};
use ou_model_hooks::feed::GRAY_500;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

pub use super::pull_request_links::{
    closed, not_connected, not_followed, not_found, read_failed, repository_not_readable,
    INDIGO_500, NOT_AN_ADDRESS,
};

/// The most pull requests one case holds: a fix is one or two, never a list
/// (`SECURITY_CASE_PULL_REQUESTS_MAX`).
pub const SECURITY_CASE_PULL_REQUESTS_MAX: u64 = 10;

const SECURITY_CASE_KEYS: [&str; 2] = ["securityCaseId", "securityCase"];
const CODE_REPOSITORY_KEYS: [&str; 2] = ["codeRepositoryId", "codeRepository"];

/// `PULL_REQUEST_LINK_TOO_MANY`.
pub const TOO_MANY: &str =
    "This case has 10 pull requests linked already. Take one off before you link another.";
/// `PULL_REQUEST_LINK_CASE_NOT_FOUND`.
pub const CASE_NOT_FOUND: &str = "This security case does not exist, or you cannot read it.";

/// `PULL_REQUEST_LINK_ALREADY_LINKED`, of `pull_request`.
pub fn already_linked(pull_request: &str) -> String {
    format!("{pull_request} is linked to this case already.")
}

/// What a link's write carries to its success: the address it was read as.
struct Linked(PullRequestLink);

/// The links a delete takes off their cases.
struct Unlinked(Vec<PgRow>);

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

    /// The link `id` of `project_id`, merged already, followed to its deploy now: found, it is
    /// written on the link and said on the case's timeline through `service`. Never fails.
    async fn follow_now(&self, service: &PgService, project_id: &str, id: Option<&str>) {
        let (Some(pool), Some(reader), Some(deploys)) = (
            self.deps.postgres.as_ref(),
            self.deps.linked_pull_requests.as_ref(),
            self.deps.linked_fix_deploys.as_ref(),
        ) else {
            return;
        };
        let (Ok(project), Some(Ok(id))) = (Uuid::parse_str(project_id), id.map(Uuid::parse_str))
        else {
            return;
        };
        SecurityCasePullRequestFollower::new(pool.clone(), Arc::clone(reader))
            .with_deploys(Arc::clone(deploys))
            .follow_by_id(service, project, id, now())
            .await;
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
        let linked = shared::count(
            ctx.service,
            "SecurityCasePullRequest",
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
        let Some(repository) = shared::find_repository(ctx.service, &project_id, &link).await?
        else {
            return Err(refuse(not_connected(&repository_name)));
        };
        let props = &create_by.props;
        if !props.is_root
            && !props.is_master_admin
            && !shared::may_read(
                ctx.service,
                props,
                "CodeRepository",
                &project_id,
                &repository.id.to_string(),
            )
            .await
        {
            return Err(refuse(repository_not_readable(&repository_name)));
        }
        let already = shared::count(
            ctx.service,
            "SecurityCasePullRequest",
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
        let read = shared::read_state(
            self.deps.linked_pull_requests.as_ref(),
            &repository,
            &link,
            |name| {
                format!("SecurityCasePullRequestService: could not read {name} for case {case_id}")
            },
        )
        .await?;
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
        // Merged already: matched to its deploy now, not at the follower's next round
        // (`SecurityCasePullRequestFollower.followById`).
        if text_of(&created, "pullRequestState") == Some(PullRequestState::Merged.as_str()) {
            self.follow_now(ctx.service, &project_id, id_of(&created, "_id").as_deref())
                .await;
        }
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
