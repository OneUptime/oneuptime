//! A PLAIN GIT REPOSITORY, READ WITH GIT'S OWN PROTOCOL OVER HTTPS (Node's
//! `GitSmartHttp`).
//!
//! A Git server that is not GitHub, GitLab, Forgejo or Gitea has no API OneUptime knows,
//! but every one that serves Git over HTTPS answers the request every clone starts with:
//! `GET <repository>/info/refs?service=git-upload-pack`, with the repository's branches
//! and the one HEAD points at. That one request checks the address and the credentials
//! when the repository is connected - read through the same guarded transport as every
//! other Git server, so it reaches nothing an API client could not.
//!
//! The answer is pkt-lines (Git's protocol v0), read with a loop, never a pattern: the
//! server wrote it.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use reqwest::Url;

use super::address::host_of;
use super::api::BackOff;
use super::http::{
    back_off_delay, clean, CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpMethod,
    CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport, CODE_HOST_MAX_FAILURE_RETRIES,
    CODE_HOST_REQUEST_TIMEOUT,
};
use super::types::is_commit_sha;

/// A branch, with its head commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitBranchRef {
    /// Its name, without `refs/heads/`.
    pub name: String,
    /// Its head commit.
    pub sha: String,
}

/// What a repository advertises to a clone (`GitRefAdvertisement`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitRefAdvertisement {
    /// The branch HEAD points at, when the server says (most do).
    pub default_branch: Option<String>,
    /// Every branch, in the server's order.
    pub branches: Vec<GitBranchRef>,
}

const BRANCH_REF_PREFIX: &str = "refs/heads/";
const SYMREF_HEAD_PREFIX: &str = "symref=HEAD:";

/// The content type of a smart HTTP advertisement.
pub const GIT_UPLOAD_PACK_ADVERTISEMENT: &str = "application/x-git-upload-pack-advertisement";

/// What git clients send: some servers answer smart HTTP only to a client that names
/// itself as git.
const GIT_USER_AGENT: &str = "git/2.47.0 (OneUptime)";

/// A plain Git repository, read with Git's own protocol.
#[derive(Clone)]
pub struct GitSmartHttp {
    clone_url: String,
    username: String,
    password: String,
    transport: Arc<dyn CodeHostTransport>,
    back_off: BackOff,
}

/// The password is never printed.
impl fmt::Debug for GitSmartHttp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitSmartHttp")
            .field("clone_url", &self.clone_url)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

impl GitSmartHttp {
    /// The repository git clones from `clone_url`, read as `username` with `password`.
    pub fn new(
        clone_url: &str,
        username: &str,
        password: &str,
        transport: Arc<dyn CodeHostTransport>,
    ) -> Self {
        Self {
            clone_url: clone_url.to_string(),
            username: username.to_string(),
            password: password.to_string(),
            transport,
            back_off: back_off_delay,
        }
    }

    /// The repository, waiting between retries as `back_off` says.
    #[cfg(any(test, feature = "testing"))]
    pub fn with_back_off(mut self, back_off: BackOff) -> Self {
        self.back_off = back_off;
        self
    }

    /// The repository's refs, as its server advertises them to a clone - which also checks
    /// the address and the credentials (`getRefs`).
    pub async fn get_refs(&self) -> Result<GitRefAdvertisement, CodeHostHttpError> {
        let response = self.request().await?;
        let host = self.host();
        let status = response.status;
        let refused = |kind: CodeHostHttpErrorKind, message: String| {
            Err(CodeHostHttpError::new(kind, message).with_status(status))
        };
        match status {
            401 => return refused(
                CodeHostHttpErrorKind::Unauthorized,
                format!("{host} refused the username and password or token. Check them, and that the token may read and write the repository."),
            ),
            403 => return refused(
                CodeHostHttpErrorKind::Forbidden,
                format!("{host} did not let these credentials read the repository."),
            ),
            404 => return refused(
                CodeHostHttpErrorKind::NotFound,
                format!("{host} has no repository at this address that these credentials can read. Check the address, and use the one you clone it with."),
            ),
            300..=399 => return refused(
                CodeHostHttpErrorKind::Rejected,
                format!("{host} answered with a redirect, which OneUptime does not follow. Use the address you clone the repository with."),
            ),
            200..=299 => {}
            _ => {
                return refused(
                    if status >= 500 {
                        CodeHostHttpErrorKind::Unavailable
                    } else {
                        CodeHostHttpErrorKind::Rejected
                    },
                    format!("{host} answered HTTP {status} to Git."),
                )
            }
        }
        let content_type = response
            .headers
            .get("content-type")
            .map(|value| value.to_lowercase())
            .unwrap_or_default();
        if content_type.starts_with(GIT_UPLOAD_PACK_ADVERTISEMENT) {
            return Ok(parse_smart_advertisement(&response.body_text));
        }
        // A "dumb" Git server serves the info/refs file as it is.
        if let Some(dumb) = parse_dumb_advertisement(&response.body_text) {
            return Ok(dumb);
        }
        refused(
            CodeHostHttpErrorKind::BadResponse,
            format!("{host} did not answer as a Git repository does. Use the address you clone the repository with (it often ends in .git)."),
        )
    }

    async fn request(&self) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let mut headers = vec![
            (
                "Accept".to_string(),
                GIT_UPLOAD_PACK_ADVERTISEMENT.to_string(),
            ),
            ("User-Agent".to_string(), GIT_USER_AGENT.to_string()),
        ];
        if !self.username.is_empty() || !self.password.is_empty() {
            headers.push((
                "Authorization".to_string(),
                format!(
                    "Basic {}",
                    STANDARD.encode(format!("{}:{}", self.username, self.password))
                ),
            ));
        }
        let request = CodeHostHttpRequest {
            method: CodeHostHttpMethod::Get,
            url: format!("{}/info/refs?service=git-upload-pack", self.clone_url),
            headers,
            body: None,
            timeout: CODE_HOST_REQUEST_TIMEOUT,
        };
        let mut failure_retries = 0u32;
        loop {
            match self.transport.send(request.clone()).await {
                Ok(response) => return Ok(response),
                Err(error) => {
                    if error.kind == CodeHostHttpErrorKind::Unavailable
                        && failure_retries < CODE_HOST_MAX_FAILURE_RETRIES
                    {
                        tokio::time::sleep((self.back_off)(failure_retries)).await;
                        failure_retries += 1;
                        continue;
                    }
                    return Err(CodeHostHttpError {
                        kind: error.kind,
                        status: error.status,
                        retry_after: error.retry_after,
                        message: clean(&error.message, &[self.password.as_str()]),
                    });
                }
            }
        }
    }

    fn host(&self) -> String {
        Url::parse(&self.clone_url)
            .map(|url| host_of(&url))
            .unwrap_or_else(|_| "The Git server".to_string())
    }
}

/// The refs of a smart HTTP advertisement (protocol v0): the service line and its flush,
/// then one pkt-line per ref, the first carrying the capabilities after a NUL
/// (`parseSmartAdvertisement`).
pub fn parse_smart_advertisement(body: &str) -> GitRefAdvertisement {
    let mut advertisement = GitRefAdvertisement::default();
    let mut seen = HashSet::new();
    // Lengths count bytes, not characters.
    let bytes = body.as_bytes();
    let mut offset = 0usize;
    while offset + 4 <= bytes.len() {
        let Some(length) = read_hex_length(&bytes[offset..offset + 4]) else {
            break;
        };
        // 0000 (flush), 0001 (delim) and 0002 (response end) carry nothing.
        if length < 4 {
            offset += 4;
            continue;
        }
        if offset + length > bytes.len() {
            break;
        }
        let line = String::from_utf8_lossy(&bytes[offset + 4..offset + length]).into_owned();
        offset += length;
        read_ref_line(&line, &mut advertisement, &mut seen);
    }
    advertisement
}

/// A dumb server's info/refs: `<sha>\t<ref>` a line - `None` for a body with no such line,
/// an HTML page say (`parseDumbAdvertisement`).
pub fn parse_dumb_advertisement(body: &str) -> Option<GitRefAdvertisement> {
    let mut advertisement = GitRefAdvertisement::default();
    let mut lines = 0usize;
    for raw_line in body.split('\n') {
        let Some(tab) = raw_line.find('\t').filter(|tab| *tab > 0) else {
            continue;
        };
        let sha = crate::js::trim(&raw_line[..tab]);
        let reference = crate::js::trim(&raw_line[tab + 1..]);
        if !is_commit_sha(sha) {
            continue;
        }
        lines += 1;
        if let Some(name) = reference.strip_prefix(BRANCH_REF_PREFIX) {
            advertisement.branches.push(GitBranchRef {
                name: name.to_string(),
                sha: sha.to_string(),
            });
        }
    }
    (lines > 0).then_some(advertisement)
}

/// A pkt-line's four hex digits.
fn read_hex_length(digits: &[u8]) -> Option<usize> {
    let text = std::str::from_utf8(digits).ok()?;
    if text.len() != 4 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    usize::from_str_radix(text, 16).ok()
}

/// One `<sha> <ref>[\0<capabilities>]\n` line (`readRefLine`).
fn read_ref_line(
    raw_line: &str,
    advertisement: &mut GitRefAdvertisement,
    seen: &mut HashSet<String>,
) {
    let mut line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
    if line.starts_with('#') {
        // "# service=git-upload-pack"
        return;
    }
    if let Some((refs, capabilities)) = line.split_once('\0') {
        line = refs;
        for capability in capabilities.split(' ') {
            let target = capability.strip_prefix(SYMREF_HEAD_PREFIX);
            if let Some(branch) = target.and_then(|target| target.strip_prefix(BRANCH_REF_PREFIX)) {
                advertisement.default_branch = Some(branch.to_string());
            }
        }
    }
    let Some(space) = line.find(' ').filter(|space| *space > 0) else {
        return;
    };
    let sha = &line[..space];
    let Some(name) = line[space + 1..].strip_prefix(BRANCH_REF_PREFIX) else {
        return;
    };
    if !is_commit_sha(sha) || name.is_empty() || !seen.insert(name.to_string()) {
        return;
    }
    advertisement.branches.push(GitBranchRef {
        name: name.to_string(),
        sha: sha.to_string(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(line: &str) -> String {
        format!("{:04x}{line}", line.len() + 4)
    }

    #[test]
    fn a_smart_advertisement_names_the_branches_and_head() {
        let sha = "a".repeat(40);
        let other = "b".repeat(40);
        let body = [
            pkt("# service=git-upload-pack\n"),
            "0000".to_string(),
            pkt(&format!(
                "{sha} HEAD\0multi_ack symref=HEAD:refs/heads/trunk agent=git/2\n"
            )),
            pkt(&format!("{sha} refs/heads/trunk\n")),
            pkt(&format!("{other} refs/heads/feature/x\n")),
            pkt(&format!("{other} refs/heads/feature/x\n")),
            pkt(&format!("{other} refs/tags/v1\n")),
            "0000".to_string(),
        ]
        .concat();
        let read = parse_smart_advertisement(&body);
        assert_eq!(read.default_branch.as_deref(), Some("trunk"));
        assert_eq!(
            read.branches,
            vec![
                GitBranchRef {
                    name: "trunk".to_string(),
                    sha: sha.clone()
                },
                GitBranchRef {
                    name: "feature/x".to_string(),
                    sha: other.clone()
                },
            ]
        );
        // A length that is not one ends the reading; one past the body too.
        assert_eq!(parse_smart_advertisement("zzzz0000").branches, Vec::new());
        assert_eq!(parse_smart_advertisement("00ff short").branches, Vec::new());
    }

    #[test]
    fn a_dumb_advertisement_is_read_a_line_at_a_time() {
        let sha = "c".repeat(40);
        let read =
            parse_dumb_advertisement(&format!("{sha}\trefs/heads/main\n{sha}\trefs/tags/v1\n"));
        assert_eq!(
            read,
            Some(GitRefAdvertisement {
                default_branch: None,
                branches: vec![GitBranchRef {
                    name: "main".to_string(),
                    sha
                }],
            })
        );
        assert_eq!(parse_dumb_advertisement("<html>sign in</html>"), None);
    }
}
