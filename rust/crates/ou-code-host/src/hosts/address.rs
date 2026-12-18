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

/// Azure DevOps Services' host (`AZURE_DEVOPS_HOST`), and the suffix of its older hosts,
/// `<organization>.visualstudio.com` (`AZURE_DEVOPS_LEGACY_HOST_SUFFIX`).
const AZURE_DEVOPS_HOST: &str = "dev.azure.com";
const AZURE_DEVOPS_LEGACY_HOST_SUFFIX: &str = ".visualstudio.com";

/// Where a repository's name follows in an Azure DevOps address (`AZURE_DEVOPS_GIT_SEGMENT`).
const AZURE_DEVOPS_GIT_SEGMENT: &str = "_git";

/// What may stand between `_git` and a repository's name: a clone that skips part of the
/// history (`AZURE_DEVOPS_CLONE_OPTIONS`).
const AZURE_DEVOPS_CLONE_OPTIONS: [&str; 2] = ["_full", "_optimized"];

/// The virtual directory an Azure DevOps Server's addresses may start with
/// (`AZURE_DEVOPS_SERVER_VIRTUAL_DIRECTORY`).
const AZURE_DEVOPS_SERVER_VIRTUAL_DIRECTORY: &str = "tfs";

/// The collection the older Services addresses may name (`AZURE_DEVOPS_LEGACY_COLLECTION`).
const AZURE_DEVOPS_LEGACY_COLLECTION: &str = "defaultcollection";

/// A Git repository's address on Azure DevOps (`AzureDevOpsRepositoryAddress`): where its file
/// API is, and its page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureDevOpsRepositoryAddress {
    /// Azure DevOps Services, rather than an Azure DevOps Server (TFS).
    pub is_services: bool,
    /// The project, as the address names it (or as the repository is named).
    pub project_name: String,
    /// The repository.
    pub repository_name: String,
    /// The repository's Git API: everything before `_git`, the project added where the
    /// address leaves it out, then `_apis/git/repositories/<name>`.
    pub api_url: String,
    /// The repository's page: the address without `.git` or a clone option.
    pub web_url: String,
}

/// An Azure DevOps address's collection, and its project when it names one.
struct AzureDevOpsPlace {
    collection: Vec<String>,
    project_name: Option<String>,
}

/// `CodeHostUrl.readAzureDevOpsRepository`: a Git repository's address on Azure DevOps -
/// Azure DevOps Services by its host, an Azure DevOps Server by the `_git` its addresses name a
/// repository after - or none for any other address, or one Azure DevOps does not give a
/// repository. Read a segment at a time, never with a pattern: a person typed it.
pub fn read_azure_devops_repository(address: &str) -> Option<AzureDevOpsRepositoryAddress> {
    let url = Url::parse(js::trim(address)).ok()?;
    if !matches!(url.scheme(), "https" | "http") {
        return None;
    }
    let mut segments: Vec<String> = Vec::new();
    for raw in url.path().split('/').filter(|raw| !raw.is_empty()) {
        let segment = js::decode_uri_component(raw)?;
        if segment == "." || segment == ".." || segment.contains('/') {
            return None;
        }
        segments.push(segment);
    }
    let git_index = segments
        .iter()
        .position(|segment| segment.to_lowercase() == AZURE_DEVOPS_GIT_SEGMENT)?;
    // After _git: the repository's name, with a clone option before it or not.
    let mut after = &segments[git_index + 1..];
    if after.len() == 2 && AZURE_DEVOPS_CLONE_OPTIONS.contains(&after[0].to_lowercase().as_str()) {
        after = &after[1..];
    }
    let [last] = after else {
        return None;
    };
    let repository_name = strip_git_suffix(last).to_string();
    if repository_name.is_empty() {
        return None;
    }
    let host = url.host_str().unwrap_or_default().to_lowercase();
    let is_services = host == AZURE_DEVOPS_HOST || host.ends_with(AZURE_DEVOPS_LEGACY_HOST_SUFFIX);
    let before = &segments[..git_index];
    let place = if is_services {
        azure_devops_services_place(&host, before)
    } else {
        azure_devops_server_place(before)
    }?;
    let origin = format!("{}//{}", protocol(&url), host_of(&url).to_lowercase());
    let project_name = place
        .project_name
        .clone()
        .unwrap_or_else(|| repository_name.clone());
    let path = |parts: &[&str]| -> String {
        parts
            .iter()
            .map(|part| format!("/{}", js::encode_uri_component(part)))
            .collect()
    };
    let collection: Vec<&str> = place.collection.iter().map(String::as_str).collect();
    let mut api_parts = collection.clone();
    api_parts.push(&project_name);
    let mut web_parts = collection;
    if let Some(project) = &place.project_name {
        web_parts.push(project);
    }
    web_parts.extend([AZURE_DEVOPS_GIT_SEGMENT, repository_name.as_str()]);
    Some(AzureDevOpsRepositoryAddress {
        is_services,
        api_url: format!(
            "{origin}{}/_apis/git/repositories/{}",
            path(&api_parts),
            js::encode_uri_component(&repository_name)
        ),
        web_url: format!("{origin}{}", path(&web_parts)),
        project_name,
        repository_name,
    })
}

/// Azure DevOps Services' collection and project, before `_git`:
/// `dev.azure.com/<organization>[/<project>]`, or
/// `<organization>.visualstudio.com[/DefaultCollection][/<project>]`
/// (`readAzureDevOpsServicesPlace`).
fn azure_devops_services_place(host: &str, before: &[String]) -> Option<AzureDevOpsPlace> {
    if host == AZURE_DEVOPS_HOST {
        return match before {
            [organization] => Some(AzureDevOpsPlace {
                collection: vec![organization.clone()],
                project_name: None,
            }),
            [organization, project] => Some(AzureDevOpsPlace {
                collection: vec![organization.clone()],
                project_name: Some(project.clone()),
            }),
            _ => None,
        };
    }
    let collection: Vec<String> = before
        .first()
        .filter(|first| first.to_lowercase() == AZURE_DEVOPS_LEGACY_COLLECTION)
        .cloned()
        .into_iter()
        .collect();
    match &before[collection.len()..] {
        [] => Some(AzureDevOpsPlace {
            collection,
            project_name: None,
        }),
        [project] => Some(AzureDevOpsPlace {
            collection,
            project_name: Some(project.clone()),
        }),
        _ => None,
    }
}

/// An Azure DevOps Server's collection and project, before `_git`
/// (`readAzureDevOpsServerPlace`). It always names its collection, under the `/tfs` virtual
/// directory or not: one segment is the collection (the project left out); two are `/tfs` and
/// the collection, or the collection and the project; more are a virtual directory and the
/// collection, then the project.
fn azure_devops_server_place(before: &[String]) -> Option<AzureDevOpsPlace> {
    let first = before.first()?;
    let starts_with_virtual_directory =
        first.to_lowercase() == AZURE_DEVOPS_SERVER_VIRTUAL_DIRECTORY;
    match before.len() {
        1 if starts_with_virtual_directory => None,
        1 => Some(AzureDevOpsPlace {
            collection: before.to_vec(),
            project_name: None,
        }),
        2 if starts_with_virtual_directory => Some(AzureDevOpsPlace {
            collection: before.to_vec(),
            project_name: None,
        }),
        _ => Some(AzureDevOpsPlace {
            collection: before[..before.len() - 1].to_vec(),
            project_name: before.last().cloned(),
        }),
    }
}

/// An Azure DevOps repository's page, for its links: its address without a clone option or
/// `.git` - or the address as it is, where it is not one (`getAzureDevOpsWebUrl`).
pub fn azure_devops_web_url(web_url: &str) -> String {
    read_azure_devops_repository(web_url).map_or_else(|| web_url.to_string(), |read| read.web_url)
}

/// A file's page on Azure DevOps, at its line (`CodeHost.getFileWebUrl` for an Azure DevOps
/// repository): the repository's page with the file's path and the branch (`GB`) or commit
/// (`GC`) it was read at - or none where `web_url` is no Azure DevOps repository's address.
pub fn azure_devops_file_url(
    web_url: &str,
    path: &str,
    reference: &str,
    is_commit: bool,
    line: i64,
) -> Option<String> {
    let repository = read_azure_devops_repository(trim_trailing_slashes(web_url))?;
    let version = if is_commit {
        format!("GC{reference}")
    } else {
        format!("GB{reference}")
    };
    let mut url = format!(
        "{}?path={}&version={}",
        repository.web_url,
        js::encode_uri_component(&format!("/{path}")),
        js::encode_uri_component(&version)
    );
    if line > 0 {
        url.push_str(&format!("&line={line}"));
    }
    Some(url)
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

    fn azure(address: &str) -> Option<AzureDevOpsRepositoryAddress> {
        read_azure_devops_repository(address)
    }

    #[test]
    fn a_git_repository_on_azure_devops_is_read_by_the_address_it_is_cloned_by() {
        assert_eq!(
            azure("https://dev.azure.com/acme/Shop/_git/checkout"),
            Some(AzureDevOpsRepositoryAddress {
                is_services: true,
                project_name: "Shop".to_string(),
                repository_name: "checkout".to_string(),
                api_url: "https://dev.azure.com/acme/Shop/_apis/git/repositories/checkout"
                    .to_string(),
                web_url: "https://dev.azure.com/acme/Shop/_git/checkout".to_string(),
            })
        );
        // The older Services address, with the collection it may name, and a Server's, with
        // its virtual directory or without, on its own port, or under another directory.
        for (address, api_url, is_services) in [
            (
                "https://acme.visualstudio.com/Shop/_git/checkout",
                "https://acme.visualstudio.com/Shop/_apis/git/repositories/checkout",
                true,
            ),
            (
                "https://acme.visualstudio.com/DefaultCollection/Shop/_git/checkout",
                "https://acme.visualstudio.com/DefaultCollection/Shop/_apis/git/repositories/checkout",
                true,
            ),
            (
                "https://tfs.example.com/DefaultCollection/Shop/_git/checkout",
                "https://tfs.example.com/DefaultCollection/Shop/_apis/git/repositories/checkout",
                false,
            ),
            (
                "https://tfs.example.com/tfs/DefaultCollection/Shop/_git/checkout",
                "https://tfs.example.com/tfs/DefaultCollection/Shop/_apis/git/repositories/checkout",
                false,
            ),
            (
                "http://TFS.example.com:8080/tfs/Fabrikam/Shop/_git/checkout",
                "http://tfs.example.com:8080/tfs/Fabrikam/Shop/_apis/git/repositories/checkout",
                false,
            ),
            (
                "https://devops.example.com/azure/tfs/Fabrikam/Shop/_git/checkout",
                "https://devops.example.com/azure/tfs/Fabrikam/Shop/_apis/git/repositories/checkout",
                false,
            ),
        ] {
            let read = azure(address);
            assert_eq!(read.as_ref().map(|read| read.api_url.as_str()), Some(api_url));
            assert_eq!(read.map(|read| read.is_services), Some(is_services));
        }
    }

    #[test]
    fn a_repository_whose_address_leaves_its_project_out_is_read_in_the_project_named_like_it() {
        for (address, api_url) in [
            (
                "https://dev.azure.com/acme/_git/Shop",
                "https://dev.azure.com/acme/Shop/_apis/git/repositories/Shop",
            ),
            (
                "https://acme.visualstudio.com/_git/Shop",
                "https://acme.visualstudio.com/Shop/_apis/git/repositories/Shop",
            ),
            (
                "https://acme.visualstudio.com/DefaultCollection/_git/Shop",
                "https://acme.visualstudio.com/DefaultCollection/Shop/_apis/git/repositories/Shop",
            ),
            (
                "https://tfs.example.com/DefaultCollection/_git/Shop",
                "https://tfs.example.com/DefaultCollection/Shop/_apis/git/repositories/Shop",
            ),
            (
                "https://tfs.example.com/tfs/DefaultCollection/_git/Shop",
                "https://tfs.example.com/tfs/DefaultCollection/Shop/_apis/git/repositories/Shop",
            ),
        ] {
            let read = azure(address);
            assert_eq!(
                read.as_ref()
                    .map(|read| (read.project_name.as_str(), read.repository_name.as_str())),
                Some(("Shop", "Shop")),
                "{address}"
            );
            assert_eq!(
                read.as_ref().map(|read| read.api_url.as_str()),
                Some(api_url)
            );
            // Its page is the address it was given.
            assert_eq!(read.map(|read| read.web_url), Some(address.to_string()));
        }
        // Names with spaces are read whole and written back encoded.
        let spaced = azure("https://dev.azure.com/acme/My%20Shop/_git/Check%20Out");
        assert_eq!(
            spaced.as_ref().map(|read| read.api_url.as_str()),
            Some("https://dev.azure.com/acme/My%20Shop/_apis/git/repositories/Check%20Out")
        );
        assert_eq!(
            spaced.map(|read| (read.project_name, read.repository_name)),
            Some(("My Shop".to_string(), "Check Out".to_string()))
        );
        // A clone option before the name, or .git after it, is not part of the repository.
        for address in [
            "https://dev.azure.com/acme/Shop/_git/_full/checkout",
            "https://dev.azure.com/acme/Shop/_git/_optimized/checkout",
            "https://dev.azure.com/acme/Shop/_git/checkout.git",
        ] {
            assert_eq!(
                azure_devops_web_url(address),
                "https://dev.azure.com/acme/Shop/_git/checkout"
            );
        }
        assert_eq!(
            azure_devops_web_url("https://git.example.com/team/app"),
            "https://git.example.com/team/app"
        );
    }

    #[test]
    fn a_files_page_on_azure_devops_names_its_path_and_the_branch_or_commit_it_was_read_at() {
        assert_eq!(
            azure_devops_file_url(
                "https://dev.azure.com/acme/Shop/_git/checkout.git/",
                "src/orders/a b.ts",
                "release/1",
                false,
                12
            )
            .as_deref(),
            Some("https://dev.azure.com/acme/Shop/_git/checkout?path=%2Fsrc%2Forders%2Fa%20b.ts&version=GBrelease%2F1&line=12")
        );
        assert_eq!(
            azure_devops_file_url(
                "https://tfs.example.com/DefaultCollection/Shop/_git/checkout",
                "app.ts",
                "abc1234",
                true,
                0
            )
            .as_deref(),
            Some("https://tfs.example.com/DefaultCollection/Shop/_git/checkout?path=%2Fapp.ts&version=GCabc1234")
        );
        assert_eq!(
            azure_devops_file_url("https://git.example.com/team/app", "a.ts", "main", false, 1),
            None
        );
    }

    #[test]
    fn any_other_address_is_not_azure_devops() {
        for address in [
            "https://git.example.com/team/app.git",
            "https://github.com/acme/app",
            "https://bitbucket.org/acme/app.git",
            "https://git.example.com/_git/app",
            "https://tfs.example.com/tfs/_git/app",
            "https://tfs.example.com/DefaultCollection/Shop/_git/app/extra",
            "https://tfs.example.com/DefaultCollection/Shop/_git",
            "https://tfs.example.com/DefaultCollection/Shop/_git/.git",
            "https://dev.azure.com/acme/Shop/More/_git/app",
            "https://dev.azure.com/_git/app",
            "https://acme.visualstudio.com/One/Two/_git/app",
            "ssh://git@ssh.dev.azure.com/v3/acme/Shop/checkout",
            "git@ssh.dev.azure.com:v3/acme/Shop/checkout",
            "https://tfs.example.com/Coll/Shop/_git/%E0%A4%A",
            "",
            "not an address",
        ] {
            assert_eq!(azure(address), None, "{address}");
        }
    }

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
