//! How OneUptime reaches the Git servers its projects' code is on: Node's
//! `Server/Utils/CodeRepository` and the services it keeps its records with.
//!
//! - [`kind`]: where a repository is hosted (`CodeRepositoryType`).
//! - [`allowance`]: which repositories OneUptime AI may use (`CodeRepositoryAllowance`).
//! - [`code_owners`]: who owns a file, as a repository's CODEOWNERS says, and who a pull
//!   request asks to review it (`CodeOwners`, `CodeOwnersMatching`).
//! - [`declared_code`]: which connected repository holds the code that declares a cloud
//!   resource (`DeclaredCodeChange`, `DeclaredCodeOwner`).
//! - [`task_type`]: a code-fix run's recipe (`CodeFixTaskType`).
//! - [`ci_status`]: the CI conclusion of a fix pull request (`FixPullRequestCiStatus`).
//! - [`pull_request_state`]: a pull request's state (`PullRequestState`).
//! - [`connections`]: the connections a project reaches its Git servers with
//!   (`CodeRepositoryConnectionService`).
//! - [`connector`]: GitLab, Forgejo, Gitea and Git repositories connected from Code
//!   (`CodeRepositoryConnector`).
//! - [`github`]: GitHub, reached through the OneUptime GitHub App: which project an
//!   installation is bound to, and what the server asks GitHub as the App.
//! - [`hosts`]: GitLab, Forgejo and Gitea, and any Git server over HTTPS, reached through
//!   the guarded transport with a repository's own credentials.
//! - [`linked_pull_requests`]: a pull request a person linked, its state read through its
//!   repository's GitHub App installation or connection (`LinkedPullRequestReader`).
//! - [`minted_tokens`]: the short-lived GitLab tokens a code fix pushes with, and their
//!   revocation (`CodeRepositoryMintedTokens`).
//! - [`pull_request_link`]: the address of a pull request a person pastes to link it to what it
//!   fixes, and the connected repository it is in (`PullRequestLink`).
//! - [`reproduction`]: whether a test reproduced the problem before a code fix
//!   (`FixReproductionStatus`).
//! - [`webhooks`]: GitLab's, Forgejo's and Gitea's webhooks, read into one shape
//!   (`GitLabWebhookParser`, `ForgejoWebhookParser`).
//!
//! What reads and writes OneUptime's database and talks to Git hosts over HTTPS is built
//! only with the `server` feature, on by default. Without it, only the pure code-host
//! domain types (`allowance`, `ci_status`, `code_owners`, `declared_code`, `kind`,
//! `pull_request_state`, `reproduction` and `task_type`) are built.

pub mod allowance;
pub mod ci_status;
pub mod code_owners;
pub mod declared_code;
mod js;
pub mod kind;
pub mod pull_request_state;
pub mod reproduction;
pub mod task_type;

#[cfg(feature = "server")]
pub mod connections;

#[cfg(feature = "server")]
pub mod connector;

#[cfg(feature = "server")]
pub mod github;

#[cfg(feature = "server")]
pub mod hosts;

#[cfg(feature = "server")]
pub mod linked_pull_requests;

#[cfg(feature = "server")]
pub mod minted_tokens;

#[cfg(feature = "server")]
pub mod pull_request_link;

#[cfg(feature = "server")]
pub mod webhooks;

/// The table `name`, which is in the schema this release carries.
#[cfg(feature = "server")]
fn table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, ou_db_pg::DbError> {
    ou_db_pg::metadata::find_table(name)
        .ok_or_else(|| ou_db_pg::DbError::Database(format!("No table is named {name}.")))
}

/// A query, select or record of `entries`.
#[cfg(feature = "server")]
fn object<const N: usize>(
    entries: [(&str, serde_json::Value); N],
) -> serde_json::Map<String, serde_json::Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

/// The id `value` holds - a row's `_id` or a reference - as a UUID, if it holds one.
#[cfg(feature = "server")]
fn uuid_of(value: Option<&serde_json::Value>) -> Option<uuid::Uuid> {
    value
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| uuid::Uuid::parse_str(&id).ok())
}

/// The moment `at`, as Node writes a `Date`: to the millisecond.
#[cfg(feature = "server")]
fn millis_text(at: &chrono::DateTime<chrono::Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::*;

    #[test]
    fn a_table_this_release_does_not_carry_is_refused_by_name() {
        assert!(matches!(
            table("NoSuchTable"),
            Err(ou_db_pg::DbError::Database(message)) if message == "No table is named NoSuchTable."
        ));
        assert!(table(connections::CONNECTION_TABLE).is_ok());
    }
}
