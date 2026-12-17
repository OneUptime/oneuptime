//! WHERE A RUNNER MAY TAKE A REPOSITORY THAT IS NOT ON GITHUB (Node's `GitHostGuard`).
//!
//! A GitLab, Forgejo, Gitea or Git server is an address a project member typed, so a Runner
//! reaches it the way OneUptime's server reaches any such address:
//!
//! - never loopback, link-local (the 169.254.169.254 cloud metadata address), reserved or
//!   multicast addresses, on any Runner;
//! - a global Runner, which works for every project, reaches the internet only - never a
//!   private network address, and never plain http - unless the server says it may
//!   (`isPrivateNetworkAllowed`: a self-hosted OneUptime's, on its operator's own network);
//! - git is pinned to the addresses that were checked (`http.curloptResolve`), so a name
//!   that resolves elsewhere a moment later is not followed, and follows no redirect
//!   (`http.followRedirects`).
//!
//! The pull and merge request APIs are called through the same rules ([`transport`]).
//!
//! [`transport`]: GitHostGuard::transport

use std::net::IpAddr;
use std::sync::Arc;

use ou_code_host::hosts::http::{GuardedTransport, HostLookup};
use url::Url;

use crate::code_fix_git::RunnerCodeHost;

/// What a global Runner's refusal of a private address adds.
pub const GLOBAL_RUNNER_PRIVATE_GIT_SERVER_HINT: &str = " A global Runner reaches Git servers on the internet only. Pick one of your own Runners on the repository's network for it in Code.";

/// Where this Runner may take a repository that is not on GitHub.
#[derive(Debug, Clone)]
pub struct GitHostGuard {
    is_global_runner: bool,
    allows_local_repositories: bool,
    lookup: Option<Arc<dyn HostLookup>>,
}

impl GitHostGuard {
    /// The rules of a global Runner, or of a project's own.
    pub fn new(is_global_runner: bool) -> Self {
        Self {
            is_global_runner,
            allows_local_repositories: false,
            lookup: None,
        }
    }

    /// The rules, with repositories in this machine's own files (`file://`) taken too: for
    /// tests, whose Git server is a directory.
    pub fn with_local_repositories(mut self, allowed: bool) -> Self {
        self.allows_local_repositories = allowed;
        self
    }

    /// The rules, looking host names up with `lookup`.
    pub fn with_lookup(mut self, lookup: Arc<dyn HostLookup>) -> Self {
        self.lookup = Some(lookup);
        self
    }

    /// Whether this Runner may reach a private network - and plain http there - for the
    /// repository (`mayReachPrivateNetwork`): a project's own Runner always; a global one
    /// only when the server says so with the repository's token.
    pub fn may_reach_private_network(&self, code_host: &RunnerCodeHost) -> bool {
        !self.is_global_runner || code_host.is_private_network_allowed
    }

    /// The transport the pull and merge request APIs are called through (`getTransport`).
    pub fn transport(&self, code_host: &RunnerCodeHost) -> GuardedTransport {
        let may_reach_private = self.may_reach_private_network(code_host);
        let mut transport = GuardedTransport::new(!may_reach_private);
        if !may_reach_private {
            transport = transport.with_private_network_hint(GLOBAL_RUNNER_PRIVATE_GIT_SERVER_HINT);
        }
        match &self.lookup {
            Some(lookup) => transport.with_lookup(lookup.clone()),
            None => transport,
        }
    }

    /// The `git -c` options that hold git to the addresses `remote_url` was checked at, and
    /// refuse redirects - or why this Runner may not reach it (`getGitOptions`). None for a
    /// repository on GitHub.
    pub async fn git_options(
        &self,
        remote_url: &str,
        code_host: Option<&RunnerCodeHost>,
    ) -> Result<Vec<String>, String> {
        let Some(code_host) = code_host else {
            return Ok(Vec::new());
        };
        let Ok(url) = Url::parse(remote_url) else {
            return Err("The repository's address is not a web address.".to_string());
        };
        match url.scheme() {
            "https" => {}
            "http" if self.may_reach_private_network(code_host) => {}
            "http" => {
                return Err(format!(
                    "A global Runner reaches Git servers over https only, and this repository's address is http.{GLOBAL_RUNNER_PRIVATE_GIT_SERVER_HINT}"
                ))
            }
            "file" if self.allows_local_repositories => return Ok(Vec::new()),
            _ => {
                return Err(
                    "OneUptime works in Git repositories over https (or http on your own network)."
                        .to_string(),
                )
            }
        }
        let addresses = self.transport(code_host).allowed_addresses(&url).await?;
        let mut options = vec!["-c".to_string(), "http.followRedirects=false".to_string()];
        // An address typed as itself needs no pin: nothing is looked up.
        if let (Some(url::Host::Domain(host)), Some(port)) =
            (url.host(), url.port_or_known_default())
        {
            let pinned = addresses
                .iter()
                .map(|address| match address {
                    IpAddr::V4(address) => address.to_string(),
                    IpAddr::V6(address) => format!("[{address}]"),
                })
                .collect::<Vec<_>>()
                .join(",");
            options.push("-c".to_string());
            options.push(format!("http.curloptResolve={host}:{port}:{pinned}"));
        }
        Ok(options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_code_host::kind::CodeRepositoryType;

    #[derive(Debug)]
    struct Resolves(Vec<IpAddr>);

    #[async_trait::async_trait]
    impl HostLookup for Resolves {
        async fn lookup(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
            Ok(self.0.clone())
        }
    }

    fn code_host(is_private_network_allowed: bool) -> RunnerCodeHost {
        RunnerCodeHost {
            kind: CodeRepositoryType::Git,
            host_url: "https://git.example.com".to_string(),
            api_url: None,
            web_url: None,
            username: Some("deploy".to_string()),
            project_id: None,
            has_pull_requests: false,
            is_private_network_allowed,
        }
    }

    fn guard(is_global_runner: bool, addresses: &[&str]) -> GitHostGuard {
        let addresses = addresses.iter().filter_map(|a| a.parse().ok()).collect();
        GitHostGuard::new(is_global_runner).with_lookup(Arc::new(Resolves(addresses)))
    }

    async fn options(guard: &GitHostGuard, url: &str, allowed: bool) -> Result<String, String> {
        guard
            .git_options(url, Some(&code_host(allowed)))
            .await
            .map(|options| options.join(" "))
    }

    #[tokio::test]
    async fn git_is_pinned_to_the_checked_addresses_and_follows_no_redirect() {
        let guard = guard(false, &["93.184.216.34", "2606:2800:220:1::10"]);
        assert_eq!(
            options(&guard, "https://git.example.com/team/app.git", false).await,
            Ok("-c http.followRedirects=false -c http.curloptResolve=git.example.com:443:93.184.216.34,[2606:2800:220:1::10]".to_string())
        );
        let on_its_port = options(&guard, "https://git.example.com:8443/team/app.git", false).await;
        assert!(
            on_its_port
                .as_deref()
                .is_ok_and(|options| options.contains("git.example.com:8443:93.184.216.34")),
            "{on_its_port:?}"
        );
        // GitHub is not an address anybody typed.
        assert_eq!(
            guard.git_options("https://github.com/a/b.git", None).await,
            Ok(Vec::new())
        );
    }

    #[tokio::test]
    async fn loopback_and_the_metadata_address_are_never_reached() {
        for is_global_runner in [false, true] {
            let typed = GitHostGuard::new(is_global_runner);
            for url in [
                "https://127.0.0.1/team/app.git",
                "https://[::1]/team/app.git",
                "https://169.254.169.254/latest/meta-data",
            ] {
                let refused = options(&typed, url, true).await;
                assert!(refused.is_err(), "{url}: {refused:?}");
            }
            let named = guard(is_global_runner, &["169.254.169.254"]);
            let refused = options(&named, "https://git.example.com/team/app.git", true).await;
            assert!(refused.is_err(), "{refused:?}");
        }
    }

    #[tokio::test]
    async fn only_web_addresses_are_taken() {
        let guard = GitHostGuard::new(false);
        for (url, said) in [
            ("ssh://git@git.example.com/team/app.git", "over https"),
            ("file:///srv/git/app.git", "over https"),
            ("not an address", "not a web address"),
        ] {
            let refused = options(&guard, url, true).await;
            assert!(
                refused
                    .as_ref()
                    .is_err_and(|message| message.contains(said)),
                "{url}: {refused:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_projects_own_runner_reaches_its_private_network_and_a_global_one_where_told() {
        for (is_global_runner, allowed) in [(false, false), (true, true)] {
            let guard = GitHostGuard::new(is_global_runner);
            assert_eq!(
                options(&guard, "http://10.0.0.5/team/app.git", allowed).await,
                Ok("-c http.followRedirects=false".to_string())
            );
        }
        let global = guard(true, &["10.0.0.5"]);
        let plain = options(&global, "http://git.example.com/team/app.git", false).await;
        assert!(
            plain
                .as_ref()
                .is_err_and(|message| message.contains("over https only")),
            "{plain:?}"
        );
        let typed = options(&global, "https://10.0.0.5/team/app.git", false).await;
        assert!(
            typed
                .as_ref()
                .is_err_and(|message| message.ends_with(GLOBAL_RUNNER_PRIVATE_GIT_SERVER_HINT)),
            "{typed:?}"
        );
        let named = options(&global, "https://git.example.com/team/app.git", false).await;
        assert!(named.is_err(), "{named:?}");
    }
}
