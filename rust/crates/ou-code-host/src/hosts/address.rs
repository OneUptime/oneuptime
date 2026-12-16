//! A Git server's address, and a Git repository's, as a person types them (Node's
//! `CodeHostUrl`): read a character at a time, never with a pattern, and kept as
//! OneUptime keeps them - https (or http where it is allowed), the host lowercased, no
//! credentials, query or fragment, no trailing slash.

use reqwest::Url;

use crate::js;

/// The longest address read (`MAX_CODE_HOST_URL_LENGTH`).
pub const MAX_CODE_HOST_URL_LENGTH: usize = 2000;

/// Why an address was not taken, in the words the connect dialog shows
/// (`CodeHostUrlError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostUrlError(pub String);

impl std::fmt::Display for CodeHostUrlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CodeHostUrlError {}

fn refused<T>(message: &str) -> Result<T, CodeHostUrlError> {
    Err(CodeHostUrlError(message.to_string()))
}

/// A plain Git repository's address, read (`GitRemoteAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRemoteAddress {
    /// What git clones: the origin and the path, without a trailing slash.
    pub clone_url: String,
    /// The repository's page: the clone address without its `.git`.
    pub web_url: String,
    /// `https://git.example.com`.
    pub origin: String,
    /// `git.example.com`, with a port that is not the scheme's.
    pub host: String,
    /// The path before the repository's name: `team/sub`.
    pub organization_name: String,
    /// The repository's name, without `.git`.
    pub repository_name: String,
    /// The username the address names, if it names one.
    pub username: Option<String>,
}

/// A host's address as a person types it - `gitlab.example.com`, `https://codeberg.org/`,
/// the API's own address - as OneUptime keeps it (`CodeHostUrl.normalizeHostUrl`).
pub fn normalize_host_url(raw: &str, allow_http: bool) -> Result<String, CodeHostUrlError> {
    let text = js::trim(raw);
    if text.is_empty() {
        return refused("Enter the server's address.");
    }
    if js::length(text) > MAX_CODE_HOST_URL_LENGTH {
        return refused("That address is too long.");
    }
    let with_scheme = if has_scheme(text) {
        text.to_string()
    } else {
        format!("https://{text}")
    };
    let Ok(url) = Url::parse(&with_scheme) else {
        return refused("That is not a web address. Enter it as https://git.example.com.");
    };
    assert_web_scheme(&url, allow_http)?;
    if !url.username().is_empty() || url.password().is_some() {
        return refused(
            "Leave the username and password out of the address. The access token goes in its own field.",
        );
    }
    let mut path = trim_trailing_slashes(url.path()).to_string();
    // The API's own address, pasted from the host's docs.
    for api_path in ["/api/v4", "/api/v1"] {
        if path.to_lowercase().ends_with(api_path) {
            path.truncate(path.len() - api_path.len());
        }
    }
    Ok(format!(
        "{}//{}{}",
        protocol(&url),
        host_of(&url).to_lowercase(),
        trim_trailing_slashes(&path)
    ))
}

/// A plain Git repository's address as a person pastes it: an https URL (http where it
/// is allowed) whose path names the repository (`CodeHostUrl.readGitRemoteUrl`).
pub fn read_git_remote_url(
    raw: &str,
    allow_http: bool,
) -> Result<GitRemoteAddress, CodeHostUrlError> {
    let text = js::trim(raw);
    if text.is_empty() {
        return refused("Enter the repository's address.");
    }
    if js::length(text) > MAX_CODE_HOST_URL_LENGTH {
        return refused("That address is too long.");
    }
    let lower = text.to_lowercase();
    if lower.starts_with("ssh://")
        || lower.starts_with("git://")
        || (!has_scheme(text) && looks_like_scp_address(text))
    {
        return refused(
            "OneUptime connects Git repositories over HTTPS. Use the repository's HTTPS address, with a username and a password or access token.",
        );
    }
    let with_scheme = if has_scheme(text) {
        text.to_string()
    } else {
        format!("https://{text}")
    };
    let Ok(url) = Url::parse(&with_scheme) else {
        return refused(
            "That is not a repository's address. Enter it as https://git.example.com/team/app.git.",
        );
    };
    assert_web_scheme(&url, allow_http)?;
    if url.password().is_some() {
        return refused("Leave the password out of the address. It goes in its own field.");
    }
    if url.query().is_some_and(|query| !query.is_empty())
        || url.fragment().is_some_and(|fragment| !fragment.is_empty())
    {
        return refused(
            "Use the address you clone the repository with, without anything after a ? or #.",
        );
    }
    let segments: Vec<String> = url
        .path()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| js::decode_uri_component(segment).unwrap_or_else(|| segment.to_string()))
        .collect();
    if segments.is_empty()
        || segments
            .iter()
            .any(|segment| segment == "." || segment == "..")
    {
        return refused(
            "The address needs the repository's path, as in https://git.example.com/team/app.git.",
        );
    }
    let last = segments.last().map(String::as_str).unwrap_or_default();
    let repository_name = strip_git_suffix(last);
    if repository_name.is_empty() {
        return refused("The address needs the repository's name at its end.");
    }
    let host = host_of(&url).to_lowercase();
    let origin = format!("{}//{host}", protocol(&url));
    let path = trim_trailing_slashes(url.path());
    let web_path = strip_git_suffix(path);
    let username = Some(url.username())
        .filter(|name| !name.is_empty())
        .map(|name| js::decode_uri_component(name).unwrap_or_else(|| name.to_string()));
    Ok(GitRemoteAddress {
        clone_url: format!("{origin}{path}"),
        web_url: format!("{origin}{web_path}"),
        origin,
        host,
        organization_name: segments[..segments.len() - 1].join("/"),
        repository_name: repository_name.to_string(),
        username,
    })
}

/// `text` without a last `.git`, matched whatever its case.
fn strip_git_suffix(text: &str) -> &str {
    let cut = text.len().saturating_sub(4);
    match text.get(cut..) {
        Some(suffix) if suffix.eq_ignore_ascii_case(".git") => &text[..cut],
        _ => text,
    }
}

/// A path for an address: each segment encoded, the slashes kept (`encodePath`).
pub fn encode_path(path: &str) -> String {
    path.split('/')
        .map(js::encode_uri_component)
        .collect::<Vec<_>>()
        .join("/")
}

/// `text` without the slashes it ends with (`trimTrailingSlashes`).
pub fn trim_trailing_slashes(text: &str) -> &str {
    text.trim_end_matches('/')
}

/// The host of an address, lowercased, or `""` for one that is not one (`getHostName`).
pub fn host_name(address: &str) -> String {
    Url::parse(address)
        .map(|url| host_of(&url).to_lowercase())
        .unwrap_or_default()
}

/// What `url.host` is in JavaScript: the host, with its port where it is not the
/// scheme's.
pub(crate) fn host_of(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

/// `url.protocol`: the scheme and its colon.
fn protocol(url: &Url) -> String {
    format!("{}:", url.scheme())
}

/// Whether `text` starts with a scheme and `://` (`hasScheme`).
fn has_scheme(text: &str) -> bool {
    let Some(index) = text.find("://") else {
        return false;
    };
    index > 0
        && text[..index].bytes().enumerate().all(|(position, byte)| {
            byte.is_ascii_alphabetic()
                || (position > 0
                    && (byte.is_ascii_digit() || byte == b'+' || byte == b'-' || byte == b'.'))
        })
}

/// `git@host:team/app.git`, the scp-like form of an SSH address (`looksLikeScpAddress`).
fn looks_like_scp_address(text: &str) -> bool {
    let (Some(at), Some(colon)) = (text.find('@'), text.find(':')) else {
        return false;
    };
    at > 0 && colon > at && !text[..colon].contains('/')
}

/// https, or http where it is allowed (`assertWebScheme`).
fn assert_web_scheme(url: &Url, allow_http: bool) -> Result<(), CodeHostUrlError> {
    match url.scheme() {
        "https" => Ok(()),
        "http" if allow_http => Ok(()),
        "http" => refused(
            "Use the server's https address. OneUptime sends access tokens over https only.",
        ),
        _ => refused("Use the server's https address."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normalized(raw: &str) -> Result<String, String> {
        normalize_host_url(raw, false).map_err(|error| error.0)
    }

    #[test]
    fn a_host_is_kept_as_oneuptime_keeps_it() {
        assert_eq!(
            normalized("gitlab.example.com").as_deref(),
            Ok("https://gitlab.example.com")
        );
        assert_eq!(
            normalized(" https://Codeberg.org/ ").as_deref(),
            Ok("https://codeberg.org")
        );
        assert_eq!(
            normalized("https://git.example.com/gitlab/api/v4/").as_deref(),
            Ok("https://git.example.com/gitlab")
        );
        assert_eq!(
            normalized("https://git.example.com:8443/API/V1?x=1#y").as_deref(),
            Ok("https://git.example.com:8443")
        );
        assert_eq!(
            normalize_host_url("http://git.internal", true).as_deref(),
            Ok("http://git.internal")
        );
    }

    #[test]
    fn a_host_that_is_not_one_is_refused_saying_why() {
        assert_eq!(normalized("  "), Err("Enter the server's address.".into()));
        assert_eq!(
            normalized(&"a".repeat(2001)),
            Err("That address is too long.".into())
        );
        assert_eq!(
            normalized("https://"),
            Err("That is not a web address. Enter it as https://git.example.com.".into())
        );
        assert_eq!(
            normalized("http://git.example.com"),
            Err(
                "Use the server's https address. OneUptime sends access tokens over https only."
                    .into()
            )
        );
        assert_eq!(
            normalized("ftp://git.example.com"),
            Err("Use the server's https address.".into())
        );
        assert_eq!(
            normalized("https://ada:secret@git.example.com"),
            Err("Leave the username and password out of the address. The access token goes in its own field.".into())
        );
    }

    #[test]
    fn a_git_address_is_read_into_its_parts() -> Result<(), CodeHostUrlError> {
        let address = read_git_remote_url("https://Ada@Git.Example.com/team/sub/App.git/", false)?;
        assert_eq!(
            address.clone_url,
            "https://git.example.com/team/sub/App.git"
        );
        assert_eq!(address.web_url, "https://git.example.com/team/sub/App");
        assert_eq!(address.origin, "https://git.example.com");
        assert_eq!(address.host, "git.example.com");
        assert_eq!(address.organization_name, "team/sub");
        assert_eq!(address.repository_name, "App");
        assert_eq!(address.username.as_deref(), Some("Ada"));

        let plain = read_git_remote_url("git.example.com/app", false)?;
        assert_eq!(plain.clone_url, "https://git.example.com/app");
        assert_eq!(plain.organization_name, "");
        assert_eq!(plain.username, None);
        Ok(())
    }

    #[test]
    fn a_git_address_that_is_not_one_is_refused_saying_why() {
        let read = |raw: &str| read_git_remote_url(raw, false).map_err(|error| error.0);
        let ssh = "OneUptime connects Git repositories over HTTPS. Use the repository's HTTPS address, with a username and a password or access token.";
        assert_eq!(read("git@github.com:team/app.git"), Err(ssh.into()));
        assert_eq!(read("ssh://git@host/team/app.git"), Err(ssh.into()));
        assert_eq!(read(""), Err("Enter the repository's address.".into()));
        assert_eq!(
            read("https://ada:pw@git.example.com/app.git"),
            Err("Leave the password out of the address. It goes in its own field.".into())
        );
        assert_eq!(
            read("https://git.example.com/app.git?ref=main"),
            Err(
                "Use the address you clone the repository with, without anything after a ? or #."
                    .into()
            )
        );
        assert_eq!(
            read("https://git.example.com/"),
            Err("The address needs the repository's path, as in https://git.example.com/team/app.git.".into())
        );
        assert_eq!(
            read("https://git.example.com/team/.git"),
            Err("The address needs the repository's name at its end.".into())
        );
    }

    #[test]
    fn paths_and_hosts_are_written_as_node_writes_them() {
        assert_eq!(encode_path("acme/back end"), "acme/back%20end");
        assert_eq!(trim_trailing_slashes("/a//"), "/a");
        assert_eq!(
            host_name("https://Git.Example.com:8443/x"),
            "git.example.com:8443"
        );
        assert_eq!(host_name("not an address"), "");
    }
}
