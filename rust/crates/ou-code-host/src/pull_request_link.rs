//! THE ADDRESS OF A PULL REQUEST A PERSON PASTES (Node's `PullRequestLink.ts`, #10604): which
//! repository it is in, on which server, and its number - read from its page's address as
//! each host writes one:
//!
//! - GitHub: `https://github.com/acme/search/pull/482`
//! - GitLab: `https://gitlab.com/acme/platform/search/-/merge_requests/482`
//! - Forgejo and Gitea: `https://codeberg.org/acme/search/pulls/482`
//!
//! with anything after the number - a tab (`/files`), a query, a fragment - left off. A
//! person's own pull request is linked to what it fixes by it (a security case's Fix step,
//! `SecurityCasePullRequest`), and OneUptime finds the repository the project connected under
//! Code by the same address ([`repository_address_key`]).

use url::Url;

use crate::js;
use crate::kind::CodeRepositoryType;

/// The longest address read (`PULL_REQUEST_LINK_MAX_LENGTH`).
pub const PULL_REQUEST_LINK_MAX_LENGTH: usize = 2000;

/// The largest number taken as a pull request's (`PULL_REQUEST_NUMBER_MAX`).
pub const PULL_REQUEST_NUMBER_MAX: i64 = 2_147_483_647;

/// A pull request's address, read (`PullRequestLink`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestLink {
    /// Which kind of host the address is written for.
    pub kind: CodeRepositoryType,
    /// The server's address: `https://github.com`.
    pub host_url: String,
    /// The repository's owner - a GitLab group's whole path.
    pub owner: String,
    /// The repository's own name.
    pub repository: String,
    /// The pull request's number.
    pub number: i64,
    /// The pull request's page, with nothing after its number.
    pub url: String,
    /// The repository's page: `https://github.com/acme/search`.
    pub repository_url: String,
}

impl PullRequestLink {
    /// The pull request as a person names it: `acme/search#482` (`getPullRequestLinkName`).
    pub fn name(&self) -> String {
        pull_request_link_name(&self.owner, &self.repository, self.number)
    }
}

/// A pull request as a person names it: `acme/search#482` (`getPullRequestLinkName`).
pub fn pull_request_link_name(owner: &str, repository: &str, number: i64) -> String {
    format!("{owner}/{repository}#{number}")
}

/// A pull request's number as its address writes it (`readNumber`): one to ten digits, more
/// than zero and at most [`PULL_REQUEST_NUMBER_MAX`].
fn read_number(text: Option<&str>) -> Option<i64> {
    let text = text?;
    if text.is_empty() || text.len() > 10 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number: i64 = text.parse().ok()?;
    (number > 0 && number <= PULL_REQUEST_NUMBER_MAX).then_some(number)
}

/// Whether `address` names its scheme (`HAS_SCHEME`: `^[a-z][a-z0-9+.-]*://`, in any case).
fn has_scheme(address: &str) -> bool {
    let Some((scheme, _)) = address.split_once("://") else {
        return false;
    };
    let mut chars = scheme.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

/// A pull request's address as a person pastes it, its scheme perhaps left off; `None` for
/// anything that is not a pull request's page (`parsePullRequestLink`).
pub fn parse_pull_request_link(text: Option<&str>) -> Option<PullRequestLink> {
    let address = js::trim(text.unwrap_or_default());
    if address.is_empty() || js::length(address) > PULL_REQUEST_LINK_MAX_LENGTH {
        return None;
    }
    let address = if has_scheme(address) {
        address.to_string()
    } else {
        format!("https://{address}")
    };
    let parsed = Url::parse(&address).ok()?;
    if !matches!(parsed.scheme(), "https" | "http")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    let hostname = parsed.host_str().filter(|host| !host.is_empty())?;
    // `URL.host`: the port only where it is not the scheme's own.
    let host = match parsed.port() {
        Some(port) => format!("{hostname}:{port}"),
        None => hostname.to_string(),
    };
    let host_url = format!("{}://{host}", parsed.scheme()).to_lowercase();
    let parts: Vec<String> = parsed
        .path()
        .split('/')
        .filter(|part| !part.is_empty())
        .map(|part| js::decode_uri_component(part).unwrap_or_else(|| part.to_string()))
        .collect();
    let part = |index: usize| parts.get(index).map(String::as_str);
    let link =
        |kind: CodeRepositoryType, owner: String, repository: String, number: i64, path: String| {
            let owner_path = owner
                .split('/')
                .map(js::encode_uri_component)
                .collect::<Vec<_>>()
                .join("/");
            let repository_url = format!(
                "{host_url}/{owner_path}/{}",
                js::encode_uri_component(&repository)
            );
            PullRequestLink {
                kind,
                host_url: host_url.clone(),
                owner,
                repository,
                number,
                url: format!("{repository_url}/{path}"),
                repository_url,
            }
        };

    // GitLab: {group}/{subgroups...}/{project}/-/merge_requests/{number}
    if let Some(dash) = parts.iter().position(|part| part == "-") {
        if dash >= 2 && part(dash + 1) == Some("merge_requests") {
            let number = read_number(part(dash + 2))?;
            let owner = parts.get(..dash - 1)?.join("/");
            let repository = part(dash - 1)?.to_string();
            return Some(link(
                CodeRepositoryType::GitLab,
                owner,
                repository,
                number,
                format!("-/merge_requests/{number}"),
            ));
        }
    }

    // GitHub: {owner}/{repository}/pull/{number}; Forgejo and Gitea: .../pulls/{number}.
    let tab = part(2)?;
    if parts.len() >= 4 && (tab == "pull" || tab == "pulls") {
        let number = read_number(part(3))?;
        let kind = if tab == "pull" {
            CodeRepositoryType::GitHub
        } else {
            CodeRepositoryType::Forgejo
        };
        return Some(link(
            kind,
            part(0)?.to_string(),
            part(1)?.to_string(),
            number,
            format!("{tab}/{number}"),
        ));
    }
    None
}

/// A repository's page, to hold against another (`getRepositoryAddressKey`): no scheme, no
/// case, no `.git`, no slash at the end.
pub fn repository_address_key(address: &str) -> String {
    let lowered = js::trim(address).to_lowercase();
    let without_scheme = if has_scheme(&lowered) {
        lowered
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or_default()
    } else {
        lowered.as_str()
    };
    let without_slashes = without_scheme.trim_end_matches('/');
    let without_git = without_slashes
        .strip_suffix(".git")
        .unwrap_or(without_slashes);
    without_git.trim_end_matches('/').to_string()
}

/// A repository's page as OneUptime reads it (`getRepositoryPageAddress`): its address, else a
/// GitHub repository's page from its owner and name; empty when neither is known.
pub fn repository_page_address(
    repository_url: Option<&str>,
    hosted_at: Option<&str>,
    organization_name: Option<&str>,
    repository_name: Option<&str>,
) -> String {
    if let Some(url) = repository_url.filter(|url| !url.is_empty()) {
        return url.to_string();
    }
    match (
        CodeRepositoryType::read(hosted_at),
        organization_name.filter(|name| !name.is_empty()),
        repository_name.filter(|name| !name.is_empty()),
    ) {
        (CodeRepositoryType::GitHub, Some(owner), Some(name)) => {
            format!("https://github.com/{owner}/{name}")
        }
        _ => String::new(),
    }
}

/// Whether the repository whose page is `page` is the one `link` is in (`isRepositoryOfLink`).
pub fn is_repository_of_link(page: &str, link: &PullRequestLink) -> bool {
    !page.is_empty() && repository_address_key(page) == repository_address_key(&link.repository_url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Option<PullRequestLink> {
        parse_pull_request_link(Some(text))
    }

    #[test]
    fn github_gitlab_forgejo_and_gitea_addresses_are_read() {
        assert_eq!(
            parse("https://github.com/acme/search/pull/482"),
            Some(PullRequestLink {
                kind: CodeRepositoryType::GitHub,
                host_url: "https://github.com".to_string(),
                owner: "acme".to_string(),
                repository: "search".to_string(),
                number: 482,
                url: "https://github.com/acme/search/pull/482".to_string(),
                repository_url: "https://github.com/acme/search".to_string(),
            })
        );
        assert_eq!(
            parse("https://gitlab.com/acme/platform/search/-/merge_requests/17"),
            Some(PullRequestLink {
                kind: CodeRepositoryType::GitLab,
                host_url: "https://gitlab.com".to_string(),
                owner: "acme/platform".to_string(),
                repository: "search".to_string(),
                number: 17,
                url: "https://gitlab.com/acme/platform/search/-/merge_requests/17".to_string(),
                repository_url: "https://gitlab.com/acme/platform/search".to_string(),
            })
        );
        let forgejo = parse("https://git.acme.internal:3000/acme/search/pulls/9");
        assert_eq!(
            forgejo.as_ref().map(|link| (
                link.kind,
                link.host_url.as_str(),
                link.owner.as_str(),
                link.repository.as_str(),
                link.number,
                link.url.as_str()
            )),
            Some((
                CodeRepositoryType::Forgejo,
                "https://git.acme.internal:3000",
                "acme",
                "search",
                9,
                "https://git.acme.internal:3000/acme/search/pulls/9"
            ))
        );
    }

    #[test]
    fn whatever_follows_the_number_is_left_off() {
        for pasted in [
            "https://github.com/acme/search/pull/482/files",
            "https://github.com/acme/search/pull/482/commits?w=1",
            "https://github.com/acme/search/pull/482#issuecomment-1",
            "  https://github.com/acme/search/pull/482  ",
        ] {
            assert_eq!(
                parse(pasted).map(|link| link.url),
                Some("https://github.com/acme/search/pull/482".to_string()),
                "{pasted}"
            );
        }
        assert_eq!(
            parse("https://gitlab.com/acme/search/-/merge_requests/17/diffs").map(|link| link.url),
            Some("https://gitlab.com/acme/search/-/merge_requests/17".to_string())
        );
    }

    #[test]
    fn a_scheme_left_off_is_https_and_the_host_is_read_without_its_case() {
        let link = parse("GitHub.com/acme/search/pull/482");
        assert_eq!(
            link.map(|link| (link.host_url, link.url)),
            Some((
                "https://github.com".to_string(),
                "https://github.com/acme/search/pull/482".to_string()
            ))
        );
        // The scheme's own port is left off, as `URL.host` leaves it.
        assert_eq!(
            parse("https://github.com:443/acme/search/pull/1").map(|link| link.host_url),
            Some("https://github.com".to_string())
        );
    }

    #[test]
    fn anything_that_is_not_a_pull_requests_page_is_none() {
        let long_owner = format!(
            "https://github.com/{}/s/pull/1",
            "a".repeat(PULL_REQUEST_LINK_MAX_LENGTH)
        );
        let long_number = format!("https://github.com/acme/search/pull/{}", "9".repeat(12));
        for pasted in [
            "",
            "   ",
            "not a link",
            "https://github.com/acme/search",
            "https://github.com/acme/search/issues/482",
            "https://github.com/acme/search/pull/",
            "https://github.com/acme/search/pull/abc",
            "https://github.com/acme/search/pull/0",
            "https://github.com/acme/search/pull/-4",
            "https://gitlab.com/-/merge_requests/17",
            "ftp://github.com/acme/search/pull/482",
            "https://user:secret@github.com/acme/search/pull/482",
            long_number.as_str(),
            long_owner.as_str(),
        ] {
            assert_eq!(parse(pasted), None, "{pasted}");
        }
        assert_eq!(parse_pull_request_link(None), None);
    }

    #[test]
    fn named_as_a_person_names_it() {
        let link = parse("https://gitlab.com/acme/platform/search/-/merge_requests/17");
        assert_eq!(
            link.map(|link| link.name()),
            Some("acme/platform/search#17".to_string())
        );
    }

    #[test]
    fn a_repositorys_page_is_held_against_another_whatever_its_scheme_case_slash_or_git() {
        let key = repository_address_key("https://github.com/acme/search");
        for same in [
            "http://github.com/acme/search",
            "https://GitHub.com/Acme/Search/",
            "https://github.com/acme/search.git",
            "https://github.com/acme/search.git/",
        ] {
            assert_eq!(repository_address_key(same), key, "{same}");
        }
        assert_ne!(
            repository_address_key("https://github.com/acme/searcher"),
            key
        );
    }

    #[test]
    fn a_repositorys_page_is_its_address_else_a_github_repositorys_own() {
        assert_eq!(
            repository_page_address(Some("https://gitlab.com/a/b"), Some("GitLab"), None, None),
            "https://gitlab.com/a/b"
        );
        assert_eq!(
            repository_page_address(None, Some("GitHub"), Some("acme"), Some("search")),
            "https://github.com/acme/search"
        );
        // A repository made before hosts were told apart is a GitHub one.
        assert_eq!(
            repository_page_address(Some(""), None, Some("acme"), Some("search")),
            "https://github.com/acme/search"
        );
        assert_eq!(
            repository_page_address(None, Some("GitLab"), Some("acme"), Some("search")),
            ""
        );
        let link = parse("https://github.com/Acme/Search/pull/3");
        assert!(link
            .as_ref()
            .is_some_and(|link| is_repository_of_link("https://github.com/acme/search.git", link)));
        assert!(!link
            .as_ref()
            .is_some_and(|link| is_repository_of_link("", link)));
    }
}
