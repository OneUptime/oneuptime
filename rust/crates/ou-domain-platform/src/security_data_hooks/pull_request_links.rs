//! What a pull request a person links as a fix needs, whatever it fixes - a security case
//! (`SecurityCasePullRequest`, #10604) or a Data Security issue (`DataSecurityIssuePullRequest`,
//! #10831): its address as a write sends it, the repository the project connected under Code that
//! it is in, whether the person may read that repository, its state as its host answers, and the
//! refusals both share word for word (Node's `SecurityCasePullRequestLink.ts`).

use super::common::{id_of, object, select, table, text_of};
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::linked_pull_requests::{
    LinkedPullRequestReadProblem, LinkedPullRequestState, LinkedPullRequestStates, LinkedRepository,
};
use ou_code_host::pull_request_link::{
    is_repository_of_link, repository_page_address, PullRequestLink,
};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// `Indigo500`: the colour of a linked pull request's line.
pub const INDIGO_500: &str = "#6366f1";

/// The most repositories of a project a link is matched against (`LIMIT_PER_PROJECT`).
const REPOSITORIES_READ: u32 = 10_000;

/// `PULL_REQUEST_LINK_NOT_AN_ADDRESS`.
pub const NOT_AN_ADDRESS: &str = "Paste the address of a pull request as its page shows it, like https://github.com/acme/search/pull/482.";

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

/// `PULL_REQUEST_LINK_READ_FAILED`, of `pull_request`.
pub fn read_failed(pull_request: &str) -> String {
    format!("OneUptime could not read {pull_request} just now. Try again in a minute.")
}

/// A write refused with `message`, said to the person as it is.
pub(super) fn refuse(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// What a link's address is, as a write sends it: text, or Node's `URL` on the wire.
pub(super) fn address_of(data: &PgRow) -> Option<&str> {
    match data.get("pullRequestUrl") {
        Some(Value::Object(wire)) => wire.get("value").and_then(Value::as_str),
        value => value.and_then(Value::as_str),
    }
}

/// How many links of `table_name` match `query`, read as OneUptime itself.
pub(super) async fn count(
    service: &PgService,
    table_name: &str,
    query: serde_json::Map<String, Value>,
) -> Result<u64, DbError> {
    Ok(service
        .count_by(
            table(table_name)?,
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
pub(super) async fn find_repository(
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
            github_app_installation_id: text_of(row, "gitHubAppInstallationId").map(str::to_string),
        })
    }))
}

/// Whether the person may read the record `id` of `table_name` in the project, as their own
/// reads of it find it - its permissions and its labels: a read that fails counts as not.
pub(super) async fn may_read(
    service: &PgService,
    props: &InteractionProps,
    table_name: &str,
    project_id: &str,
    id: &str,
) -> bool {
    let Ok(table) = table(table_name) else {
        return false;
    };
    service
        .find_by(
            table,
            object([("_id", json!(id)), ("projectId", json!(project_id))]),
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
/// (`LinkedPullRequestReader.readState`), refused in the person's words where it cannot be read.
/// `failed` says what was being linked, for the log: `SecurityCasePullRequestService: ... for
/// case <id>`.
pub(super) async fn read_state(
    reader: Option<&Arc<dyn LinkedPullRequestStates>>,
    repository: &LinkedRepository,
    link: &PullRequestLink,
    failed: impl FnOnce(&str) -> String,
) -> Result<LinkedPullRequestState, DbError> {
    let repository_name = format!("{}/{}", link.owner, link.repository);
    let name = link.name();
    let Some(reader) = reader else {
        return Err(refuse(not_followed(&repository_name)));
    };
    match reader.read_state(repository, link.number).await {
        Ok(read) => Ok(read),
        Err(LinkedPullRequestReadProblem::NotFollowed) => {
            Err(refuse(not_followed(&repository_name)))
        }
        Err(LinkedPullRequestReadProblem::NotFound) => Err(refuse(not_found(&name))),
        Err(LinkedPullRequestReadProblem::ReadFailed(reason)) => {
            tracing::error!("{}: {reason}", failed(&name));
            Err(refuse(read_failed(&name)))
        }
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
            not_found("acme/search#4"),
            "acme/search#4 does not exist, or the repository's connection cannot see it."
        );
    }
}
