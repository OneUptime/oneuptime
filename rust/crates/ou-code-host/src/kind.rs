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
}
