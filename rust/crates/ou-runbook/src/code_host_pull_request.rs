//! A FIX'S MERGE OR PULL REQUEST WHERE ONLY THE RUNNER REACHES THE GIT SERVER, AND A
//! PUSHED BRANCH WHERE THERE IS NONE TO OPEN (Node's `PullRequestOpener` and
//! `PushedBranches`, `packages/Runner/Utils`).
//!
//! OneUptime opens a fix's pull request itself wherever its server reaches the host
//! (`serverOpensPullRequest`). A GitLab, Forgejo or Gitea server only the project's own
//! Runner reaches - on its private network - is the Runner's to open it on, with the token
//! it pushed with: a merge request on GitLab (`POST /projects/{id}/merge_requests`), a pull
//! request on Forgejo and Gitea (`POST /repos/{owner}/{repo}/pulls`), called through the
//! egress guard, with the token in a header.
//!
//! A plain Git repository has no pull request API OneUptime knows: the branch is pushed,
//! and the run says where - and where to open the pull request when the server's pages are
//! known - instead of claiming a pull request it does not have.

use std::sync::Arc;

use ou_code_host::hosts::address::{encode_path, trim_trailing_slashes};
use ou_code_host::hosts::forgejo::ForgejoApi;
use ou_code_host::hosts::gitlab::GitLabApi;
use ou_code_host::hosts::http::{CodeHostHttpErrorKind, CodeHostTransport, GuardedTransport};
use ou_code_host::kind::CodeRepositoryType;
use url::Url;

use crate::code_agent::{CodeFixBackendClient, RecordPullRequestRequest, VerificationOutcome};
use crate::code_fix_git::{CodeFixRepositoryToken, RunnerCodeHost};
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

/// The transport a Git server's API is called through, as Node's `GitHostGuard
/// .getTransport` builds it: the egress guard, pinned addresses, no redirects. A global
/// Runner reaches no private address - and no plain http - unless the server says it may
/// for the repository; a project's own Runner may.
pub fn guarded_transport(
    code_host: &RunnerCodeHost,
    is_global_runner: bool,
) -> Arc<dyn CodeHostTransport> {
    let may_reach_private_network = !is_global_runner || code_host.is_private_network_allowed;
    Arc::new(GuardedTransport::new(!may_reach_private_network))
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
}

/// A merge or pull request the Runner opened itself, and how its record went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerOpenedPullRequest {
    /// Its page, its secrets hidden.
    pub url: String,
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
        transport,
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
    Ok(RunnerOpenedPullRequest { url, unrecorded })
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
    async fn a_github_or_git_repository_opens_nothing_here() {
        for code_host in [None, Some((CodeRepositoryType::Git, None))] {
            let token = token(code_host);
            let opened = open_on_code_host(
                &token,
                Arc::new(GuardedTransport::new(true)),
                "fix",
                "main",
                "Fix",
                "Body",
            )
            .await;
            assert!(opened.is_err(), "{opened:?}");
        }
    }
}
