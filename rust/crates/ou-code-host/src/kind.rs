//! Where a code repository is hosted, and so how OneUptime reaches it (Node's
//! `CodeRepositoryType`):
//!
//! - GitHub: through the OneUptime GitHub App, installed on the account.
//! - GitLab: GitLab.com or a self-managed GitLab, with an access token.
//! - Forgejo: a Forgejo or Gitea server - Codeberg among them - with an access token.
//!   Forgejo keeps Gitea's API, so one client reads both.
//! - Git: any Git repository over HTTPS, with a username and a password or token.

/// Where a code repository is hosted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CodeRepositoryType {
    /// GitHub, through the OneUptime GitHub App.
    GitHub,
    /// GitLab.com or a self-managed GitLab.
    GitLab,
    /// A Forgejo or Gitea server.
    Forgejo,
    /// Any Git repository over HTTPS.
    Git,
}

impl CodeRepositoryType {
    /// Every host, in Node's order.
    pub const ALL: [Self; 4] = [Self::GitHub, Self::GitLab, Self::Forgejo, Self::Git];

    /// The value Node stores for it (`repositoryHostedAt`, `provider`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::GitLab => "GitLab",
            Self::Forgejo => "Forgejo",
            Self::Git => "Git",
        }
    }

    /// The host `value` names, if it names one exactly (`CodeHost.isKnownType`).
    pub fn from_known(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// The host `value` names, GitHub for anything else (`CodeHost.readType`): a
    /// repository made before hosts were told apart is a GitHub one.
    pub fn read(value: Option<&str>) -> Self {
        value.and_then(Self::from_known).unwrap_or(Self::GitHub)
    }

    /// The host's name for a pull request (`CodeHostFacts.pullRequestTerm`): GitLab's is
    /// a merge request.
    pub fn pull_request_term(self) -> &'static str {
        match self {
            Self::GitLab => "merge request",
            Self::GitHub | Self::Forgejo | Self::Git => "pull request",
        }
    }

    /// Whether the host is connected with an access token (`CodeHost.usesAccessToken`):
    /// GitLab, Forgejo and Gitea.
    pub fn uses_access_token(self) -> bool {
        matches!(self, Self::GitLab | Self::Forgejo)
    }

    /// Whether AI opens a pull (or merge) request with its change there
    /// (`CodeHostCapability.PullRequests`): every host but a plain Git server.
    pub fn has_pull_requests(self) -> bool {
        !matches!(self, Self::Git)
    }

    /// Whether OneUptime reviews the host's pull requests against production
    /// (`CodeHostCapability.ProductionReview`): GitHub, GitLab, Forgejo and Gitea.
    pub fn has_production_review(self) -> bool {
        !matches!(self, Self::Git)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_is_read_by_the_value_node_stores() {
        for kind in CodeRepositoryType::ALL {
            assert_eq!(CodeRepositoryType::from_known(kind.as_str()), Some(kind));
            assert_eq!(CodeRepositoryType::read(Some(kind.as_str())), kind);
        }
        assert_eq!(CodeRepositoryType::from_known("gitlab"), None);
        assert_eq!(CodeRepositoryType::from_known(""), None);
        assert_eq!(
            CodeRepositoryType::read(Some("Bitbucket")),
            CodeRepositoryType::GitHub
        );
        assert_eq!(CodeRepositoryType::read(None), CodeRepositoryType::GitHub);
    }

    #[test]
    fn each_host_has_the_facts_node_gives_it() {
        use CodeRepositoryType::*;
        assert_eq!(GitLab.pull_request_term(), "merge request");
        for kind in [GitHub, Forgejo, Git] {
            assert_eq!(kind.pull_request_term(), "pull request");
        }
        assert!(GitLab.uses_access_token() && Forgejo.uses_access_token());
        assert!(!GitHub.uses_access_token() && !Git.uses_access_token());
        for kind in [GitHub, GitLab, Forgejo] {
            assert!(kind.has_pull_requests() && kind.has_production_review());
        }
        assert!(!Git.has_pull_requests() && !Git.has_production_review());
    }
}
