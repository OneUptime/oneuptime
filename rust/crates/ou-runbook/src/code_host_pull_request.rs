//! A FIX'S MERGE OR PULL REQUEST WHERE ONLY THE RUNNER REACHES THE GIT SERVER, AND A
//! PUSHED BRANCH WHERE THERE IS NONE TO OPEN (Node's `PullRequestOpener` and
//! `PushedBranches`, `packages/Runner/Utils`).
//!
//! OneUptime opens a fix's pull request itself wherever its server reaches the host
//! (`serverOpensPullRequest`). A GitLab, Forgejo or Gitea server only the project's own
//! Runner reaches - on its private network - is the Runner's to open it on, with the token
//! it pushed with: a merge request on GitLab (`POST /projects/{id}/merge_requests`), a pull
//! request on Forgejo and Gitea (`POST /repos/{owner}/{repo}/pulls`), called through the
//! egress guard, with the token in a header. Who owns the code it changes is asked to review
//! it, by the CODEOWNERS of the clone ([`ask_code_owners`]).
//!
//! A plain Git repository has no pull request API OneUptime knows: the branch is pushed,
//! and the run says where - and where to open the pull request when the server's pages are
//! known - instead of claiming a pull request it does not have.

use std::path::Path;
use std::sync::Arc;

use ou_code_host::code_owners::{
    code_owners_search_paths, parse_code_owners, reviewers_of_paths, ReviewersAsk,
    MAX_CODE_OWNERS_FILE_LENGTH,
};
use ou_code_host::hosts::address::{encode_path, trim_trailing_slashes};
use ou_code_host::hosts::forgejo::ForgejoApi;
use ou_code_host::hosts::gitlab::GitLabApi;
use ou_code_host::hosts::http::{CodeHostHttpErrorKind, CodeHostTransport};
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::reproduction::FixReproductionEvidence;
use url::Url;

use crate::code_agent::{CodeFixBackendClient, RecordPullRequestRequest, VerificationOutcome};
use crate::code_fix_git::CodeFixRepositoryToken;
use crate::code_fix_log::CodeFixTaskLog;
use crate::governance::SecretRedactor;

/// How much of a pull request's description goes with its record (Node's
/// `body.substring(0, 1000)`).
pub const MAX_RECORDED_DESCRIPTION_LENGTH: usize = 1_000;

/// The longest description a pull request is opened with (`PullRequestCreator
/// .MAX_BODY_LENGTH`).
pub const MAX_PULL_REQUEST_BODY_LENGTH: usize = 65536;

/// What ends a description cut to [`MAX_PULL_REQUEST_BODY_LENGTH`].
const BODY_TRUNCATION_NOTICE: &str = "\n\n---\n\n> _This description was truncated because it exceeded GitHub's maximum pull request body length._";

/// A description held to what every host takes, saying so when it is cut
/// (`PullRequestCreator.truncateBody`). Counted in characters.
pub fn truncate_body(body: &str) -> String {
    if body.chars().count() <= MAX_PULL_REQUEST_BODY_LENGTH {
        return body.to_string();
    }
    let kept = MAX_PULL_REQUEST_BODY_LENGTH - BODY_TRUNCATION_NOTICE.chars().count();
    format!(
        "{}{BODY_TRUNCATION_NOTICE}",
        body.chars().take(kept).collect::<String>()
    )
}

/// A merge or pull request the Runner opened (`PullRequestResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedOnCodeHost {
    /// The server's id for it.
    pub id: i64,
    /// Its number in the repository: GitLab's `iid`, Forgejo's number.
    pub number: i64,
    /// Its page.
    pub html_url: String,
}

/// Opens the merge (GitLab) or pull (Forgejo, Gitea) request of `head_branch` into
/// `base_branch` with the token the Runner pushed with (`PullRequestOpener.open`). Refused
/// for a repository whose host takes none, saying so.
pub async fn open_on_code_host(
    token: &CodeFixRepositoryToken,
    transport: Arc<dyn CodeHostTransport>,
    head_branch: &str,
    base_branch: &str,
    title: &str,
    body: &str,
) -> Result<OpenedOnCodeHost, String> {
    let Some(code_host) = token.code_host.as_ref() else {
        return Err("The server named no Git server for this repository.".to_string());
    };
    let kind = code_host.kind;
    let term = kind.pull_request_term();
    if !code_host.has_pull_requests
        || code_host.api_url.is_none()
        || !matches!(
            kind,
            CodeRepositoryType::GitLab | CodeRepositoryType::Forgejo
        )
    {
        return Err(format!(
            "{} repositories get a pushed branch, not a pull request.",
            kind.as_str()
        ));
    }
    let owner = token.organization_name.clone().unwrap_or_default();
    let name = token.repository_name.clone().unwrap_or_default();
    let body = truncate_body(body);
    let opened = match kind {
        CodeRepositoryType::GitLab => {
            let project = code_host
                .project_id
                .clone()
                .unwrap_or_else(|| format!("{owner}/{name}"));
            GitLabApi::new(&code_host.host_url, &token.token, transport)
                .create_merge_request(&project, head_branch, base_branch, title, &body)
                .await
        }
        _ => {
            ForgejoApi::new(
                &code_host.host_url,
                &token.token,
                transport,
                Some(kind.as_str()),
            )
            .create_pull_request(&owner, &name, head_branch, base_branch, title, &body)
            .await
        }
    };
    let opened = opened.map_err(|error| {
        let message = if error.kind == CodeHostHttpErrorKind::Conflict {
            format!("one is already open for {head_branch}")
        } else {
            error.message
        };
        format!("Failed to open the {term}: {message}")
    })?;
    let html_url = if opened.html_url.is_empty() {
        code_host
            .web_url
            .as_deref()
            .map(|web_url| {
                format!(
                    "{}/{}/{}",
                    trim_trailing_slashes(web_url),
                    if kind == CodeRepositoryType::GitLab {
                        "-/merge_requests"
                    } else {
                        "pulls"
                    },
                    opened.number
                )
            })
            .unwrap_or_default()
    } else {
        opened.html_url
    };
    Ok(OpenedOnCodeHost {
        id: opened.id,
        number: opened.number,
        html_url,
    })
}

/// A change pushed to `head_branch` whose pull (or merge) request the Runner opens itself.
#[derive(Debug, Clone)]
pub struct RunnerPullRequestAsk<'a> {
    /// The run's task.
    pub task_id: &'a str,
    /// The repository it is opened in.
    pub code_repository_id: &'a str,
    /// The branch the run pushed.
    pub head_branch: &'a str,
    /// The branch it is to be merged into.
    pub base_branch: &'a str,
    /// Its title.
    pub title: String,
    /// Its description.
    pub body: String,
    /// How the build and test of the change went.
    pub verification: &'a VerificationOutcome,
    /// Whether a test reproduced the problem before the fix, for a task that shows it.
    pub reproduction: Option<&'a FixReproductionEvidence>,
    /// The clone the change was made in, whose CODEOWNERS says who is asked to review it.
    pub repository_path: &'a Path,
    /// The files it changes.
    pub changed_files: &'a [String],
}

/// A merge or pull request the Runner opened itself, and how its record went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerOpenedPullRequest {
    /// Its page, its secrets hidden.
    pub url: String,
    /// Its number in the repository.
    pub number: i64,
    /// Its record, when `record-pull-request` did not take it: it goes with the run's
    /// Completed status instead (Node's `unrecordedPullRequests`).
    pub unrecorded: Option<RecordPullRequestRequest>,
}

/// Opens the merge (GitLab) or pull (Forgejo, Gitea) request of `ask` with the token the
/// Runner pushed with, through `transport`, and records it on OneUptime with everything
/// Node's Runner sent (`openPullRequest` without `opensPullRequestOnServer`, then
/// `recordOpenedPullRequest`). A record that fails is logged and handed back, never fails
/// the run: its pull request is open by then.
pub async fn open_and_record_on_code_host(
    client: &CodeFixBackendClient,
    log: &CodeFixTaskLog,
    redactor: &SecretRedactor,
    token: &CodeFixRepositoryToken,
    transport: Arc<dyn CodeHostTransport>,
    ask: RunnerPullRequestAsk<'_>,
) -> Result<RunnerOpenedPullRequest, String> {
    let hide = |text: String| redactor.redact(&text, &[]);
    let term = token.pull_request_term();
    let head_branch = ask.head_branch;
    log.info(format!("Opening the {term}..."));
    let opened = open_on_code_host(
        token,
        Arc::clone(&transport),
        head_branch,
        ask.base_branch,
        &ask.title,
        &ask.body,
    )
    .await
    .map_err(|err| {
        hide(format!(
            "The change is on branch {head_branch}, but no {term} was opened: {err}"
        ))
    })?;
    if opened.html_url.is_empty() {
        return Err(format!(
            "The {term} of branch {head_branch} was opened as number {}, but {} did not say where it is, so OneUptime cannot link it.",
            opened.number,
            token.kind().as_str()
        ));
    }
    let url = hide(opened.html_url.clone());
    log.info(format!("Opened the {term}: {url}"));
    if let Err(err) = ask_code_owners(
        token,
        transport,
        opened.number,
        ask.repository_path,
        ask.changed_files,
    )
    .await
    {
        log.warning(hide(format!(
            "The {term} is open, but its code owners could not be asked to review it: {err}"
        )));
    }
    let record = RecordPullRequestRequest {
        task_id: ask.task_id.to_string(),
        code_repository_id: ask.code_repository_id.to_string(),
        pull_request_url: opened.html_url,
        pull_request_number: Some(opened.number),
        pull_request_id: Some(opened.id),
        description: Some(
            ask.body
                .chars()
                .take(MAX_RECORDED_DESCRIPTION_LENGTH)
                .collect(),
        ),
        title: ask.title,
        head_ref_name: head_branch.to_string(),
        base_ref_name: ask.base_branch.to_string(),
        runner_verification_status: Some(ask.verification.status.as_str().to_string()),
        runner_verification_summary: Some(ask.verification.summary.clone()),
        reproduction_evidence: ask.reproduction.map(FixReproductionEvidence::to_json),
    };
    let unrecorded = match client.record_pull_request(&record).await {
        Ok(_) => None,
        Err(err) => {
            log.error(hide(format!(
                "Opened {url} but could not record it: {err} - keeping it for the run's Completed report"
            )));
            Some(record)
        }
    };
    Ok(RunnerOpenedPullRequest {
        url,
        number: opened.number,
        unrecorded,
    })
}

/// The CODEOWNERS of the clone at `repository_path`, where `kind`'s host looks for it: read
/// inside the clone alone, whatever a link in it points at.
fn local_code_owners(repository_path: &Path, kind: CodeRepositoryType) -> Option<String> {
    let root = std::fs::canonicalize(repository_path).ok()?;
    code_owners_search_paths(kind).iter().find_map(|path| {
        let file = std::fs::canonicalize(root.join(path)).ok()?;
        if !file.starts_with(&root) || !file.is_file() {
            return None;
        }
        let text = std::fs::read(&file).ok()?;
        let text = String::from_utf8_lossy(&text);
        Some(text.chars().take(MAX_CODE_OWNERS_FILE_LENGTH).collect())
    })
}

/// Asks who owns the code a pull (or merge) request changes to review it
/// (`requestCodeHostReviewers`), by the CODEOWNERS of the clone: nobody where there is none.
/// The token's own account opened it, so it is never asked.
async fn ask_code_owners(
    token: &CodeFixRepositoryToken,
    transport: Arc<dyn CodeHostTransport>,
    number: i64,
    repository_path: &Path,
    changed_files: &[String],
) -> Result<(), String> {
    let Some(code_host) = token.code_host.as_ref() else {
        return Ok(());
    };
    let Some(text) = local_code_owners(repository_path, code_host.kind) else {
        return Ok(());
    };
    let owner = token.organization_name.clone().unwrap_or_default();
    let name = token.repository_name.clone().unwrap_or_default();
    let asked = reviewers_of_paths(
        &parse_code_owners(&text),
        &ReviewersAsk {
            kind: code_host.kind,
            organization_name: &owner,
            file_paths: changed_files,
            author_login: code_host.username.as_deref(),
        },
    );
    if asked.is_empty() {
        return Ok(());
    }
    if code_host.kind == CodeRepositoryType::GitLab {
        let project = code_host
            .project_id
            .clone()
            .unwrap_or_else(|| format!("{owner}/{name}"));
        GitLabApi::new(&code_host.host_url, &token.token, transport)
            .request_reviewers(&project, number, &asked.reviewers)
            .await
            .map(|_| ())
    } else {
        ForgejoApi::new(
            &code_host.host_url,
            &token.token,
            transport,
            Some(code_host.kind.as_str()),
        )
        .request_reviewers(&owner, &name, number, &asked)
        .await
    }
    .map_err(|error| error.message)
}

/// Whose web pages a repository's address follows (`CodeHostWebFlavor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WebFlavor {
    GitHub,
    GitLab,
    Forgejo,
    Bitbucket,
}

/// The host's own pages for GitHub, GitLab and Forgejo; for a Git repository, the pages of
/// the public Git services OneUptime knows by name, and none for the rest
/// (`CodeHost.getWebFlavor`). An Azure DevOps repository gets no link here: the person
/// opens its pull request on Azure DevOps.
fn web_flavor(kind: CodeRepositoryType, web_url: &str) -> Option<WebFlavor> {
    match kind {
        CodeRepositoryType::GitHub => Some(WebFlavor::GitHub),
        CodeRepositoryType::GitLab => Some(WebFlavor::GitLab),
        CodeRepositoryType::Forgejo => Some(WebFlavor::Forgejo),
        CodeRepositoryType::Git => {
            let host = Url::parse(web_url)
                .ok()?
                .host_str()
                .map(str::to_lowercase)?;
            match host.as_str() {
                "github.com" => Some(WebFlavor::GitHub),
                "gitlab.com" => Some(WebFlavor::GitLab),
                "codeberg.org" => Some(WebFlavor::Forgejo),
                "bitbucket.org" => Some(WebFlavor::Bitbucket),
                _ => None,
            }
        }
    }
}

/// `encodeURIComponent`, for a query's value.
fn encode_component(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

/// A branch's page on the host, when its pages are known (`CodeHost.getBranchWebUrl`).
pub fn branch_web_url(
    kind: CodeRepositoryType,
    web_url: Option<&str>,
    branch: &str,
) -> Option<String> {
    let web = trim_trailing_slashes(web_url.unwrap_or_default());
    if web.is_empty() || branch.is_empty() {
        return None;
    }
    let encoded = encode_path(branch);
    match web_flavor(kind, web)? {
        WebFlavor::GitHub => Some(format!("{web}/tree/{encoded}")),
        WebFlavor::GitLab => Some(format!("{web}/-/tree/{encoded}")),
        WebFlavor::Forgejo => Some(format!("{web}/src/branch/{encoded}")),
        WebFlavor::Bitbucket => Some(format!("{web}/branch/{encoded}")),
    }
}

/// Where a person opens a pull request from a branch AI pushed, into the branch it started
/// from, when the host's pages are known (`CodeHost.getNewPullRequestWebUrl`).
pub fn new_pull_request_web_url(
    kind: CodeRepositoryType,
    web_url: Option<&str>,
    branch: &str,
    base_branch: &str,
) -> Option<String> {
    let web = trim_trailing_slashes(web_url.unwrap_or_default());
    if web.is_empty() || branch.is_empty() {
        return None;
    }
    let head = encode_path(branch);
    let base = (!base_branch.is_empty()).then(|| encode_path(base_branch));
    match web_flavor(kind, web)? {
        WebFlavor::GitHub => Some(match base {
            Some(base) => format!("{web}/compare/{base}...{head}?expand=1"),
            None => format!("{web}/compare/{head}?expand=1"),
        }),
        WebFlavor::GitLab => {
            let mut link = format!(
                "{web}/-/merge_requests/new?{}={}",
                encode_component("merge_request[source_branch]"),
                encode_component(branch)
            );
            if !base_branch.is_empty() {
                link.push_str(&format!(
                    "&{}={}",
                    encode_component("merge_request[target_branch]"),
                    encode_component(base_branch)
                ));
            }
            Some(link)
        }
        WebFlavor::Forgejo => Some(match base {
            Some(base) => format!("{web}/compare/{base}...{head}"),
            None => format!("{web}/compare/{head}"),
        }),
        WebFlavor::Bitbucket => {
            let mut link = format!(
                "{web}/pull-requests/new?source={}",
                encode_component(branch)
            );
            if !base_branch.is_empty() {
                link.push_str(&format!("&dest={}", encode_component(base_branch)));
            }
            Some(link)
        }
    }
}

/// A change pushed to a branch of a repository with no pull requests (`PushedBranch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushedBranch {
    /// `team/app`.
    pub repository_name: String,
    /// The branch the change is on.
    pub branch_name: String,
    /// The branch it started from.
    pub base_branch_name: String,
    /// The branch's page, when the server's pages are known.
    pub branch_url: Option<String>,
    /// Where the person opens the pull request, when the server's pages are known.
    pub new_pull_request_url: Option<String>,
}

impl PushedBranch {
    /// The branch `branch_name` pushed with `token`, from `base_branch_name`
    /// (`PushedBranches.create`).
    pub fn create(
        token: &CodeFixRepositoryToken,
        branch_name: &str,
        base_branch_name: &str,
    ) -> Self {
        let kind = token.kind();
        let web_url = token
            .code_host
            .as_ref()
            .and_then(|code_host| code_host.web_url.as_deref());
        Self {
            repository_name: [
                token.organization_name.as_deref(),
                token.repository_name.as_deref(),
            ]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("/"),
            branch_name: branch_name.to_string(),
            base_branch_name: base_branch_name.to_string(),
            branch_url: branch_web_url(kind, web_url, branch_name),
            new_pull_request_url: new_pull_request_web_url(
                kind,
                web_url,
                branch_name,
                base_branch_name,
            ),
        }
    }

    /// What the person reads about it: where the work is, then the one thing left to do -
    /// open the pull request, linked where the server's pages are known
    /// (`PushedBranches.describe`).
    pub fn describe(&self) -> String {
        let next = match &self.new_pull_request_url {
            Some(link) => format!(
                "[Open a pull request]({link}) from it into `{}`.",
                self.base_branch_name
            ),
            None => format!(
                "Open a pull request from it into `{}` on your Git server.",
                self.base_branch_name
            ),
        };
        format!(
            "Pushed the branch `{}` to {}. {next}",
            self.branch_name, self.repository_name
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::code_fix_git::RunnerCodeHost;
    use crate::git_host_guard::GitHostGuard;

    fn token(kind: Option<(CodeRepositoryType, Option<&str>)>) -> CodeFixRepositoryToken {
        CodeFixRepositoryToken {
            token: "secret".to_string(),
            repository_url: None,
            organization_name: Some("team".to_string()),
            repository_name: Some("app".to_string()),
            username: "ada".to_string(),
            server_opens_pull_request: false,
            code_host: kind.map(|(kind, web_url)| RunnerCodeHost {
                kind,
                host_url: "https://git.example.com".to_string(),
                api_url: None,
                web_url: web_url.map(str::to_string),
                username: Some("ada".to_string()),
                project_id: None,
                has_pull_requests: kind.has_pull_requests(),
                is_private_network_allowed: true,
            }),
        }
    }

    #[test]
    fn a_pushed_branch_says_where_to_open_its_pull_request_when_the_pages_are_known() {
        let on_known_service = PushedBranch::create(
            &token(Some((
                CodeRepositoryType::Git,
                Some("https://gitlab.com/team/app"),
            ))),
            "oneuptime/fix-0f8fad5b",
            "main",
        );
        assert_eq!(
            on_known_service.branch_url.as_deref(),
            Some("https://gitlab.com/team/app/-/tree/oneuptime/fix-0f8fad5b")
        );
        assert_eq!(
            on_known_service.describe(),
            "Pushed the branch `oneuptime/fix-0f8fad5b` to team/app. [Open a pull request](https://gitlab.com/team/app/-/merge_requests/new?merge_request%5Bsource_branch%5D=oneuptime%2Ffix-0f8fad5b&merge_request%5Btarget_branch%5D=main) from it into `main`."
        );
        let elsewhere = PushedBranch::create(
            &token(Some((
                CodeRepositoryType::Git,
                Some("https://git.example.com/team/app"),
            ))),
            "oneuptime/fix-0f8fad5b",
            "main",
        );
        assert_eq!(elsewhere.branch_url, None);
        assert_eq!(
            elsewhere.describe(),
            "Pushed the branch `oneuptime/fix-0f8fad5b` to team/app. Open a pull request from it into `main` on your Git server."
        );
    }

    #[test]
    fn new_pull_request_pages_follow_each_hosts_own() {
        assert_eq!(
            new_pull_request_web_url(
                CodeRepositoryType::Git,
                Some("https://github.com/team/app/"),
                "fix/a b",
                "main"
            )
            .as_deref(),
            Some("https://github.com/team/app/compare/main...fix/a%20b?expand=1")
        );
        assert_eq!(
            new_pull_request_web_url(
                CodeRepositoryType::Git,
                Some("https://codeberg.org/team/app"),
                "fix",
                ""
            )
            .as_deref(),
            Some("https://codeberg.org/team/app/compare/fix")
        );
        assert_eq!(
            new_pull_request_web_url(
                CodeRepositoryType::Git,
                Some("https://bitbucket.org/team/app"),
                "fix",
                "main"
            )
            .as_deref(),
            Some("https://bitbucket.org/team/app/pull-requests/new?source=fix&dest=main")
        );
        assert_eq!(
            new_pull_request_web_url(CodeRepositoryType::Git, None, "fix", "main"),
            None
        );
    }

    #[test]
    fn a_long_description_is_cut_saying_so() {
        let body = "x".repeat(MAX_PULL_REQUEST_BODY_LENGTH + 10);
        let cut = truncate_body(&body);
        assert_eq!(cut.chars().count(), MAX_PULL_REQUEST_BODY_LENGTH);
        assert!(cut.ends_with(BODY_TRUNCATION_NOTICE));
        assert_eq!(truncate_body("short"), "short");
    }

    #[tokio::test]
    async fn a_github_or_git_repository_opens_nothing_here() -> Result<(), String> {
        let git = token(Some((CodeRepositoryType::Git, None)));
        let code_host = git.code_host.clone();
        let guarded = code_host.map(|host| GitHostGuard::new(true).transport(&host));
        for token in [token(None), git] {
            let transport = guarded.clone().ok_or("a Git repository has a Git server")?;
            let opened =
                open_on_code_host(&token, Arc::new(transport), "fix", "main", "Fix", "Body").await;
            assert!(opened.is_err(), "{opened:?}");
        }
        Ok(())
    }
}
