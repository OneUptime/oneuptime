//! `DataSecurityIssuePullRequest` model hooks (`DataSecurityIssuePullRequestService.ts`, #10831):
//! a pull request a person links to a Data Security issue as its fix. A link is kept only when
//! OneUptime can follow it, as a security case's is ([`super::pull_request_links`]): the issue is
//! the project's, the person may read it, and it is open or resolved, not set aside; the address
//! is a pull request's page on a repository the project connected under Code, that the person may
//! read, through a connection that reads its pull requests; and it is not linked to the issue
//! already, nor closed without merging. Anything else is refused saying why and what to do. What
//! OneUptime read of it - its repository, number, state, merge commit - and the production check
//! its issue's store calls for, it writes itself. What is linked and taken off is on the issue's
//! timeline.
//!
//! Linked, it is on the issue's timeline, and OneUptime starts following it
//! (`DataSecurityLinkedFixes::start_following`): a leak's baseline taken at once, a pull request
//! merged already set waiting for the deploy that ships it and checked at once, and its timeline
//! line says OneUptime follows it to production. Taken off, the timeline says so.

use super::common::{date_text, id_of, now, object, select, table, text_of, SecurityDataHookDeps};
use super::pull_request_links::{
    self as shared, address_of, closed, not_connected, refuse, repository_not_readable, INDIGO_500,
    NOT_AN_ADDRESS,
};
use super::security_case_task::changed;
use crate::data_security::feed::{write_issue_line, IssueLine, GRAY_500};
use crate::data_security::kinds::TELEMETRY_KINDS;
use crate::data_security::linked_fixes::{linked_fix_markdown, production_fields_when_merged};
use crate::data_security::reconciler::status;
use async_trait::async_trait;
use ou_code_host::pull_request_link::{parse_pull_request_link, pull_request_link_name};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, PgRow, PgService,
};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Value};
use uuid::Uuid;

/// The most pull requests one issue holds: a fix is one or two, never a list
/// (`DATA_SECURITY_ISSUE_PULL_REQUESTS_MAX`).
pub const DATA_SECURITY_ISSUE_PULL_REQUESTS_MAX: u64 = 10;

/// `ISSUE_PULL_REQUEST_ISSUE_NOT_FOUND`.
pub const ISSUE_NOT_FOUND: &str = "This issue does not exist, or you cannot read it.";
/// `ISSUE_PULL_REQUEST_TOO_MANY`.
pub const TOO_MANY: &str =
    "This issue has 10 pull requests linked already. Take one off before you link another.";
/// `ISSUE_PULL_REQUEST_SET_ASIDE`.
pub const SET_ASIDE: &str = "This issue was set aside: its risk was accepted, or it is not an issue. Reopen it to link the pull request that fixes it.";

/// `ISSUE_PULL_REQUEST_ALREADY_LINKED`, of `pull_request` (`owner/name#number`).
pub fn already_linked(pull_request: &str) -> String {
    format!("{pull_request} is linked to this issue already.")
}

/// `FixProductionCheck.TelemetryLeak`: the service's new version no longer writes the data.
pub const CHECK_TELEMETRY_LEAK: &str = "TelemetryLeak";
/// `FixProductionCheck.StoreConfiguration`: the store passes its check once the change is
/// applied.
pub const CHECK_STORE_CONFIGURATION: &str = "StoreConfiguration";

/// `DataSecurityIssueFeedEventType.FixLinked`.
pub const EVENT_FIX_LINKED: &str = "FixLinked";
/// `DataSecurityIssueFeedEventType.FixUnlinked`.
pub const EVENT_FIX_UNLINKED: &str = "FixUnlinked";

const ISSUE_KEYS: [&str; 2] = ["dataSecurityIssueId", "dataSecurityIssue"];
const CODE_REPOSITORY_KEYS: [&str; 2] = ["codeRepositoryId", "codeRepository"];

/// Which issues take a link (`canIssueTakePullRequest`): an open one, or a resolved one - a fix
/// that merged after the check passed still says how it was fixed. One set aside (its risk
/// accepted, or not an issue) was closed by a person's decision, and a fix linked to it would
/// watch nothing.
pub fn can_issue_take_pull_request(issue_status: Option<&str>) -> bool {
    matches!(issue_status, Some(status::OPEN | status::RESOLVED))
}

/// What production is watched for once the fix merges, by its issue's store
/// (`DataSecurityFixTarget.checkOfStore`): a telemetry store's issue is a leak in the code that
/// writes it; any other store's, its configuration - and so is one whose store is gone.
pub fn check_of_store_kind(kind: Option<&str>) -> &'static str {
    match kind {
        Some(kind) if TELEMETRY_KINDS.contains(&kind) => CHECK_TELEMETRY_LEAK,
        _ => CHECK_STORE_CONFIGURATION,
    }
}

/// A linked pull request as a person names it (`getLinkedFixName`): `acme/checkout#482` from
/// what OneUptime wrote of it, else its address.
pub fn linked_fix_name(row: &PgRow) -> String {
    let number = row
        .get("pullRequestNumber")
        .and_then(Value::as_i64)
        .filter(|number| *number != 0);
    let organization = text_of(row, "repoOrganizationName").filter(|name| !name.is_empty());
    let repository = text_of(row, "repoName").filter(|name| !name.is_empty());
    match (organization, repository, number) {
        (Some(organization), Some(repository), Some(number)) => {
            pull_request_link_name(organization, repository, number)
        }
        _ => address_of(row).unwrap_or_default().to_string(),
    }
}

/// `linkedFixMarkdown`: the pull request one click away when it has a page (`describeLink`),
/// plus what OneUptime does next for its production check (`TelemetryLeak` vs
/// `StoreConfiguration`).
pub fn linked_fix_line(name: &str, url: &str, check: Option<&str>) -> String {
    linked_fix_markdown(name, url, check)
}

/// `unlinkedFixMarkdown`.
pub fn unlinked_fix_line(name: &str) -> String {
    FeedMarkdown::template(
        &["🔗 Took the pull request **", "** off this issue's fixes."],
        &[MarkdownArg::Text(name)],
    )
    .into_string()
}

/// The links a delete takes off their issues.
struct Unlinked(Vec<PgRow>);

/// Model hooks for `DataSecurityIssuePullRequest` (`DataSecurityIssuePullRequestService`).
#[derive(Debug, Clone, Default)]
pub struct DataSecurityIssuePullRequestHooks {
    deps: SecurityDataHookDeps,
}

impl DataSecurityIssuePullRequestHooks {
    /// The hooks, reaching `deps`: the linked pull requests' reader among them.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }

    /// The production check the issue's store calls for (`checkOfStore`), read as OneUptime.
    async fn check_of_store(
        service: &PgService,
        project_id: &str,
        data_store_id: Option<&str>,
    ) -> Result<&'static str, DbError> {
        let Some(data_store_id) = data_store_id else {
            return Ok(CHECK_STORE_CONFIGURATION);
        };
        let found = service
            .find_by(
                table("DataStore")?,
                object([
                    ("_id", json!(data_store_id)),
                    ("projectId", json!(project_id)),
                ]),
                Some(&select(&["_id", "kind"])),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(check_of_store_kind(
            found.rows.first().and_then(|store| text_of(store, "kind")),
        ))
    }
}

#[async_trait]
impl ModelHooks for DataSecurityIssuePullRequestHooks {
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
        let issue_id = relation_id::read_into_id_column(
            &mut create_by.data,
            &ISSUE_KEYS,
            "Data Security Issue",
        )?;
        let (Some(project_id), Some(issue_id)) = (project_id, issue_id) else {
            return Err(refuse(ISSUE_NOT_FOUND));
        };
        let is_oneuptime = create_by.props.is_root || create_by.props.is_master_admin;
        // Only an issue the person may read: one held from them by its labels is not found.
        if !is_oneuptime
            && !shared::may_read(
                ctx.service,
                &create_by.props,
                "DataSecurityIssue",
                &project_id,
                &issue_id,
            )
            .await
        {
            return Err(refuse(ISSUE_NOT_FOUND));
        }
        let issue = ctx
            .service
            .find_by(
                table("DataSecurityIssue")?,
                object([("_id", json!(issue_id)), ("projectId", json!(project_id))]),
                Some(&select(&["_id", "status", "dataStoreId"])),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let Some(issue) = issue.rows.first() else {
            return Err(refuse(ISSUE_NOT_FOUND));
        };
        if !can_issue_take_pull_request(text_of(issue, "status")) {
            return Err(refuse(SET_ASIDE));
        }
        let linked = shared::count(
            ctx.service,
            "DataSecurityIssuePullRequest",
            object([
                ("projectId", json!(project_id)),
                ("dataSecurityIssueId", json!(issue_id)),
            ]),
        )
        .await?;
        if linked >= DATA_SECURITY_ISSUE_PULL_REQUESTS_MAX {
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
        // Linking reads the pull request through the project's connection: whoever links one may
        // read its repository in OneUptime, as Code's own pages let them.
        if !is_oneuptime
            && !shared::may_read(
                ctx.service,
                &create_by.props,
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
            "DataSecurityIssuePullRequest",
            object([
                ("projectId", json!(project_id)),
                ("dataSecurityIssueId", json!(issue_id)),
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
                format!(
                    "DataSecurityIssuePullRequestService: could not read {name} for issue {issue_id}"
                )
            },
        )
        .await?;
        if read.state == PullRequestState::Closed {
            return Err(refuse(closed(&name)));
        }
        let check = Self::check_of_store(
            ctx.service,
            &project_id,
            id_of(issue, "dataStoreId").as_deref(),
        )
        .await?;

        // What OneUptime read of it, written by OneUptime: the issue checked above and the
        // repository found from the address under their ID columns and no other name of them.
        let data = &mut create_by.data;
        data.insert("projectId".to_string(), json!(project_id));
        relation_id::stamp(data, &ISSUE_KEYS, Some(issue_id.as_str()));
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
        data.insert("productionCheck".to_string(), json!(check));
        if read.state == PullRequestState::Merged {
            data.insert(
                "mergedAt".to_string(),
                json!(date_text(read.merged_at.unwrap_or(at))),
            );
            if let Some(sha) = read.merge_commit_sha.filter(|sha| !sha.is_empty()) {
                data.insert("mergeCommitSha".to_string(), json!(sha));
            }
            // Merged already: its check waits for the deploy that ships it, as an AI fix's does.
            if let Some(start) = production_fields_when_merged(Some(check), None, at) {
                data.insert("productionStatus".to_string(), json!(start.status.as_str()));
                data.insert(
                    "productionStatusAt".to_string(),
                    json!(date_text(start.status_at)),
                );
                data.insert("productionSummary".to_string(), json!(start.summary));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let (Some(created_id), Some(project_id), Some(issue_id)) = (
            id_of(&created, "_id").and_then(|id| Uuid::parse_str(&id).ok()),
            id_of(&created, "projectId").and_then(|id| Uuid::parse_str(&id).ok()),
            id_of(&created, "dataSecurityIssueId").and_then(|id| Uuid::parse_str(&id).ok()),
        ) else {
            return Ok(created);
        };
        let author = id_of(&created, "createdByUserId")
            .or_else(|| on_create.create_by.props.user_id.clone());
        let line = linked_fix_line(
            &linked_fix_name(&created),
            address_of(&created).unwrap_or_default(),
            text_of(&created, "productionCheck"),
        );
        // The link is kept; what is said about it never undoes that.
        write_issue_line(
            ctx.service,
            project_id,
            issue_id,
            IssueLine {
                event_type: EVENT_FIX_LINKED,
                color: INDIGO_500,
                markdown: &line,
            },
            author.as_deref(),
        )
        .await;
        // A leak's baseline now, and a merged one's check at once. Never fails.
        if let Some(starter) = &self.deps.data_security_linked_fixes {
            starter.start_following(project_id, created_id).await;
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        // The rows are gone by the time the delete succeeds: read them here.
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select(&[
                    "_id",
                    "projectId",
                    "dataSecurityIssueId",
                    "repoOrganizationName",
                    "repoName",
                    "pullRequestNumber",
                    "pullRequestUrl",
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
            let (Some(project_id), Some(issue_id)) = (
                id_of(row, "projectId").and_then(|id| Uuid::parse_str(&id).ok()),
                id_of(row, "dataSecurityIssueId").and_then(|id| Uuid::parse_str(&id).ok()),
            ) else {
                continue;
            };
            let line = unlinked_fix_line(&linked_fix_name(row));
            write_issue_line(
                ctx.service,
                project_id,
                issue_id,
                IssueLine {
                    event_type: EVENT_FIX_UNLINKED,
                    color: GRAY_500,
                    markdown: &line,
                },
                author.as_deref(),
            )
            .await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> PgRow {
        serde_json::from_value(value).unwrap_or_default()
    }

    #[test]
    fn only_an_open_or_resolved_issue_takes_a_pull_request() {
        assert!(can_issue_take_pull_request(Some("Open")));
        assert!(can_issue_take_pull_request(Some("Resolved")));
        assert!(!can_issue_take_pull_request(Some("Accepted")));
        assert!(!can_issue_take_pull_request(Some("Not an issue")));
        assert!(!can_issue_take_pull_request(None));
    }

    #[test]
    fn a_telemetry_store_s_fix_is_watched_for_the_leak_any_other_for_its_configuration() {
        for kind in TELEMETRY_KINDS {
            assert_eq!(check_of_store_kind(Some(kind)), "TelemetryLeak", "{kind}");
        }
        assert_eq!(
            check_of_store_kind(Some("PostgreSQL")),
            "StoreConfiguration"
        );
        assert_eq!(check_of_store_kind(None), "StoreConfiguration");
    }

    #[test]
    fn a_link_is_named_from_what_oneuptime_wrote_of_it_else_by_its_address() {
        assert_eq!(
            linked_fix_name(&row(json!({
                "repoOrganizationName": "acme",
                "repoName": "checkout",
                "pullRequestNumber": 482,
                "pullRequestUrl": "https://github.com/Acme/Checkout/pull/482",
            }))),
            "acme/checkout#482"
        );
        assert_eq!(
            linked_fix_name(&row(json!({
                "repoOrganizationName": "acme",
                "pullRequestUrl": "https://github.com/acme/checkout/pull/482",
            }))),
            "https://github.com/acme/checkout/pull/482"
        );
        assert_eq!(linked_fix_name(&PgRow::new()), "");
    }

    #[test]
    fn its_lines_keep_what_people_wrote_as_text() {
        assert_eq!(
            linked_fix_line(
                "acme/checkout#482",
                "https://github.com/acme/checkout/pull/482",
                Some(CHECK_TELEMETRY_LEAK),
            ),
            "🔗 Linked the pull request [acme/checkout#482](https://github.com/acme/checkout/pull/482) as this issue's fix. OneUptime follows it to production: once it ships, the issue counts as fixed in code when the new version no longer writes the data."
        );
        assert_eq!(
            linked_fix_line(
                "acme/checkout#482",
                "acme/checkout#482",
                Some(CHECK_STORE_CONFIGURATION),
            ),
            "🔗 Linked the pull request **acme/checkout#482** as this issue's fix. OneUptime follows it: once it merges and the change is applied, the issue counts as fixed in infrastructure code when the store passes its check."
        );
        assert_eq!(
            unlinked_fix_line("acme/checkout#482"),
            "🔗 Took the pull request **acme/checkout#482** off this issue's fixes."
        );
        assert_eq!(
            already_linked("acme/checkout#482"),
            "acme/checkout#482 is linked to this issue already."
        );
    }
}
