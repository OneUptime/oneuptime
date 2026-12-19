//! WHERE A RUNNING FUNCTION'S FILE LIVES IN THE PROJECT'S CODE (Node's `SourceLocator`, and
//! what it takes from `StackTraceRepoResolver`).
//!
//! A frame names a file as the running process saw it - an absolute path in a container
//! (`/app/src/orders/parser.ts`), a path under a build directory, a Windows path. The
//! project's repositories name it relative to their root. This finds, for each frame, the
//! repository and path that hold it, and a link to the line on its host:
//!
//! - only in repositories the person may read, that OneUptime reaches and whose files it
//!   reads;
//! - the frame's path has its container prefix taken off (a library's file, under
//!   `node_modules` or `site-packages`, is nobody's own code and gets no link), then is
//!   matched by its longest suffix in each repository's files;
//! - a match is used when it is strong (two or more path segments), or when it is the file
//!   name alone but that name is found once, in one repository only. Two repositories that
//!   match a frame equally well leave it without a link: a link that might be the wrong file
//!   is worse than none.

use std::collections::HashMap;

use ou_code_host::hosts::address::{azure_devops_file_url, encode_path, trim_trailing_slashes};
use ou_code_host::hosts::types::is_commit_sha;
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Value};

use uuid::Uuid;

use super::access::{connection_summaries, is_code_readable, Repository};
use super::host::{HostReader, Tree};
use super::CodeTaskApiState;

/// The most repositories whose files one request reads (`MAX_REPOSITORIES_PROBED`).
pub(crate) const MAX_REPOSITORIES_PROBED: usize = 10;

/// A suffix of at least this many path segments is a strong match
/// (`STRONG_MATCH_MIN_SEGMENTS`).
pub(crate) const STRONG_MATCH_MIN_SEGMENTS: usize = 2;

/// Frames inside dependency directories never point at first-party code
/// (`DEPENDENCY_FRAME_MARKERS`).
const DEPENDENCY_FRAME_MARKERS: [&str; 5] = [
    "/node_modules/",
    "/site-packages/",
    "/dist-packages/",
    "/vendor/",
    "/gems/",
];

/// A frame to find.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Frame {
    /// Its file, as the running process named it.
    pub(crate) file_name: String,
    /// Its line; 0 when it names none.
    pub(crate) line_number: i64,
}

/// A frame's file as a path relative to its repository, or none when it is a library's or
/// the runtime's (`normalizeCandidatePath`).
pub(crate) fn normalize_path(raw: &str) -> Option<String> {
    let path = raw.trim().replace('\\', "/");
    // `<anonymous>`, `<frozen importlib._bootstrap>` and friends are not files.
    if path.contains(['<', '>']) {
        return None;
    }
    // A Windows drive is absolute-root noise: C:/app/x.ts is /app/x.ts.
    let mut characters = path.chars();
    let has_drive = characters.next().is_some_and(|c| c.is_ascii_alphabetic())
        && characters.as_str().starts_with(":/");
    let path = if has_drive {
        path.get(2..).unwrap_or_default()
    } else {
        path.as_str()
    };
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let probe = format!("/{}", parts.join("/"));
    if DEPENDENCY_FRAME_MARKERS
        .iter()
        .any(|marker| probe.contains(marker))
    {
        return None;
    }
    // Where containers and functions are deployed, which is no part of the repository.
    let within = match parts.as_slice() {
        ["usr", "src", "app", rest @ ..] | ["var", "task", rest @ ..] if !rest.is_empty() => rest,
        ["app", rest @ ..] | ["home", _, rest @ ..] if !rest.is_empty() => rest,
        all => all,
    };
    let mut within = within;
    while let [".", rest @ ..] = within {
        within = rest;
    }
    // A source file has a name with an extension.
    let (_, extension) = within.last()?.rsplit_once('.')?;
    let is_file = !extension.is_empty()
        && extension
            .chars()
            .all(|character| character.is_ascii_alphanumeric());
    is_file.then(|| within.join("/"))
}

/// `matchFrameToRepositoryPath`: where in a repository's files `tree` a frame's file is, the
/// frame naming it as the running process saw it (`/app/src/billing/charge.ts`): its path once
/// its container prefix is taken off, when that is one of `tree`'s, else the one file of `tree`
/// whose path ends with it. None for a library's or the runtime's file, and when none or
/// several end so: a path that may be the wrong file is worse than none.
pub fn match_frame_to_repository_path(raw: &str, tree: &[String]) -> Option<String> {
    if tree.is_empty() {
        return None;
    }
    let normalized = normalize_path(raw)?;
    if tree.contains(&normalized) {
        return Some(normalized);
    }
    let within = format!("/{normalized}");
    let mut ending = tree.iter().filter(|path| path.ends_with(&within));
    match (ending.next(), ending.next()) {
        (Some(only), None) => Some(only.clone()),
        _ => None,
    }
}

/// A repository's files, by the name each ends with.
struct Files<'a> {
    by_name: HashMap<&'a str, Vec<&'a str>>,
}

/// Where a path sits in a repository's files.
struct Match<'a> {
    path: &'a str,
    segments: usize,
    is_unique_name: bool,
}

impl<'a> Files<'a> {
    fn of(paths: &'a [String]) -> Self {
        let mut by_name: HashMap<&str, Vec<&str>> = HashMap::new();
        for path in paths {
            let name = path.rsplit('/').next().unwrap_or(path);
            by_name.entry(name).or_default().push(path);
        }
        Self { by_name }
    }

    /// The one file that ends with `path`'s longest suffix found here (`matchPathInTree`):
    /// none when not even its name is, or when several end so.
    fn find(&self, path: &str) -> Option<Match<'a>> {
        let segments: Vec<&str> = path.split('/').collect();
        let named = self.by_name.get(segments.last()?)?;
        for start in 0..segments.len() {
            let suffix = segments.get(start..)?.join("/");
            let within = format!("/{suffix}");
            let mut found = named
                .iter()
                .filter(|known| **known == suffix || known.ends_with(&within));
            if let Some(first) = found.next() {
                return found.next().is_none().then_some(Match {
                    path: first,
                    segments: segments.len() - start,
                    is_unique_name: named.len() == 1,
                });
            }
        }
        None
    }
}

/// A repository whose files were read, and at which ref.
pub(crate) struct ReadRepository {
    repository: Repository,
    tree: Tree,
    reference: String,
    is_commit_pinned: bool,
}

impl ReadRepository {
    /// The repository's id, and its files.
    pub(crate) fn into_tree(self) -> (Uuid, Tree) {
        (self.repository.id, self.tree)
    }
}

/// The branch of `repository` read when no commit is.
fn main_branch(repository: &Repository) -> &str {
    repository.main_branch_name.as_deref().unwrap_or("main")
}

/// The files of `repository` at the commit that is deployed, when the page says it, else on
/// its main branch (`matchFrames`' trees); none when they cannot be read - the others still
/// count.
pub(crate) async fn read_repository(
    repository: Repository,
    reader: &mut HostReader<'_>,
    commit_sha: Option<&str>,
) -> Option<ReadRepository> {
    let name = repository.name.clone().unwrap_or_default();
    if let Some(sha) = commit_sha {
        match reader.tree(sha).await {
            Ok(tree) => {
                return Some(ReadRepository {
                    repository,
                    tree,
                    reference: sha.to_string(),
                    is_commit_pinned: true,
                })
            }
            Err(error) => tracing::debug!("Could not read {name} at {sha}: {error}"),
        }
    }
    let branch = main_branch(&repository).to_string();
    match reader.tree(&branch).await {
        Ok(tree) => Some(ReadRepository {
            repository,
            tree,
            reference: branch,
            is_commit_pinned: false,
        }),
        Err(error) => {
            tracing::debug!("Could not read the files of {name}: {error}");
            None
        }
    }
}

impl CodeTaskApiState {
    /// `SourceLocator.getLocatableRepositories`: the repositories `props` may read in
    /// `project_id` whose files OneUptime reads, by name.
    pub(crate) async fn locatable_repositories(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
    ) -> Result<Vec<Repository>, DbError> {
        let repositories = self
            .access(props, project_id)
            .list_readable_repositories()
            .await?;
        let ids: Vec<Uuid> = repositories
            .iter()
            .map(|repository| repository.id)
            .collect();
        let summaries = connection_summaries(&self.db, project_id, &ids).await?;
        Ok(repositories
            .into_iter()
            .filter(|repository| is_code_readable(repository, summaries.get(&repository.id)))
            .collect())
    }

    /// The files of the first [`MAX_REPOSITORIES_PROBED`] of `repositories`, at `commit_sha`
    /// when one is asked for, else on their main branches (`matchFrames`' trees): one whose
    /// files cannot be read is passed over, and the rest still count.
    pub(crate) async fn read_trees(
        &self,
        project_id: Uuid,
        repositories: Vec<Repository>,
        commit_sha: Option<&str>,
    ) -> Vec<ReadRepository> {
        let mut read = Vec::new();
        for repository in repositories.into_iter().take(MAX_REPOSITORIES_PROBED) {
            match self.readers.reader(project_id, &repository).await {
                Ok(mut reader) => {
                    read.extend(read_repository(repository, &mut reader, commit_sha).await);
                }
                Err(error) => tracing::debug!("Could not read a repository's files: {error}"),
            }
        }
        read
    }
}

/// The commit a page's frames ran at, when it names one (`normalizeCommitSha`).
pub(crate) fn read_commit_sha(raw: Option<&Value>) -> Option<String> {
    raw.and_then(Value::as_str)
        .map(str::trim)
        .filter(|sha| is_commit_sha(sha))
        .map(str::to_lowercase)
}

/// The file's page on its host, at its line (`getFileUrl`).
fn file_url(read: &ReadRepository, path: &str, line: i64) -> String {
    let repository = &read.repository;
    let provider = repository.provider();
    let base = match repository.repository_url.as_deref() {
        Some(url) => trim_trailing_slashes(url).to_string(),
        None if provider == CodeRepositoryType::GitHub => format!(
            "https://github.com/{}/{}",
            encode_path(repository.organization_name.as_deref().unwrap_or_default()),
            encode_path(repository.repository_name.as_deref().unwrap_or_default())
        ),
        None => return String::new(),
    };
    let file = encode_path(path);
    let reference = encode_path(&read.reference);
    let page = match provider {
        // GitHub reads a branch's "/" as part of its name only when it is encoded.
        CodeRepositoryType::GitHub => {
            format!("blob/{}/{file}", reference.replace('/', "%2F"))
        }
        CodeRepositoryType::GitLab => format!("-/blob/{reference}/{file}"),
        CodeRepositoryType::Forgejo if read.is_commit_pinned => {
            format!("src/commit/{reference}/{file}")
        }
        CodeRepositoryType::Forgejo => format!("src/branch/{reference}/{file}"),
        // Azure DevOps, the one Git server whose files are read: its page for the file.
        CodeRepositoryType::Git => {
            return azure_devops_file_url(&base, path, &read.reference, read.is_commit_pinned, line)
                .unwrap_or_default()
        }
    };
    let anchor = if line > 0 {
        format!("#L{line}")
    } else {
        String::new()
    };
    format!("{base}/{page}{anchor}")
}

/// Each frame's file in the repositories read, with its link (`matchFrames`). With a commit
/// asked for (`says_ref`), each link says which ref it was found at.
pub(crate) fn match_frames(
    frames: &[Frame],
    repositories: &[ReadRepository],
    says_ref: bool,
) -> Vec<Value> {
    let files: Vec<Files<'_>> = repositories
        .iter()
        .map(|read| Files::of(&read.tree))
        .collect();
    let mut links = Vec::new();
    for frame in frames {
        let Some(path) = normalize_path(&frame.file_name) else {
            continue;
        };
        let matches: Vec<(&ReadRepository, Match<'_>)> = repositories
            .iter()
            .zip(&files)
            .filter_map(|(read, files)| Some((read, files.find(&path)?)))
            .collect();
        let best = matches
            .iter()
            .map(|(_, found)| found.segments)
            .max()
            .unwrap_or(0);
        let mut as_good = matches.iter().filter(|(_, found)| found.segments == best);
        // Two repositories as likely as each other: no link.
        let (Some((read, found)), None) = (as_good.next(), as_good.next()) else {
            continue;
        };
        let is_strong = found.segments >= STRONG_MATCH_MIN_SEGMENTS;
        if !is_strong && !(found.is_unique_name && matches.len() == 1) {
            continue;
        }
        let line = frame.line_number.max(0);
        let repository = &read.repository;
        let name = repository
            .name
            .as_ref()
            .or(repository.repository_name.as_ref());
        let mut link = json!({
            "fileName": frame.file_name,
            "lineNumber": line,
            "repositoryId": repository.id.to_string(),
            "repositoryName": name,
            "path": found.path,
            "url": file_url(read, found.path, line),
        });
        if says_ref {
            link["ref"] = json!(read.reference);
            link["isCommitPinned"] = json!(read.is_commit_pinned);
        }
        links.push(link);
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use uuid::Uuid;

    fn read(id: u128, host: &str, url: &str, paths: &[&str]) -> ReadRepository {
        ReadRepository {
            repository: Repository {
                id: Uuid::from_u128(id),
                name: Some(format!("repository-{id}")),
                repository_hosted_at: Some(host.to_string()),
                organization_name: Some("acme".to_string()),
                repository_name: Some("app".to_string()),
                main_branch_name: Some("release/1".to_string()),
                repository_url: (!url.is_empty()).then(|| url.to_string()),
                ..Repository::default()
            },
            tree: Arc::new(paths.iter().map(ToString::to_string).collect()),
            reference: "release/1".to_string(),
            is_commit_pinned: false,
        }
    }

    fn frame(file_name: &str, line_number: i64) -> Frame {
        Frame {
            file_name: file_name.to_string(),
            line_number,
        }
    }

    fn urls(frames: &[Frame], repositories: &[ReadRepository]) -> Vec<String> {
        match_frames(frames, repositories, false)
            .iter()
            .filter_map(|link| link["url"].as_str().map(str::to_string))
            .collect()
    }

    #[test]
    fn a_frames_path_loses_where_it_was_deployed_and_a_librarys_is_nobodys_code() {
        for (raw, path) in [
            ("/usr/src/app/src/a.ts", Some("src/a.ts")),
            ("/var/task/a.py", Some("a.py")),
            ("/app/src//a.ts", Some("src/a.ts")),
            ("/home/node/svc/a.ts", Some("svc/a.ts")),
            ("C:\\\\app\\\\src\\\\a.cs", Some("src/a.cs")),
            ("./src/a.ts", Some("src/a.ts")),
            ("src/a.ts", Some("src/a.ts")),
            ("/app/node_modules/express/index.js", None),
            ("node_modules/express/index.js", None),
            ("<anonymous>", None),
            ("/app/bin/server", None),
            ("  ", None),
        ] {
            assert_eq!(normalize_path(raw).as_deref(), path, "{raw}");
        }
    }

    #[test]
    fn a_frames_file_is_the_one_path_of_the_repository_it_ends() {
        let tree: Vec<String> = [
            "services/pay/src/billing/charge.ts",
            "src/index.ts",
            "web/src/index.ts",
            "README.md",
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        for (raw, path) in [
            // The repository's own path wins outright.
            ("/app/src/index.ts", Some("src/index.ts")),
            // Else the one file whose path ends with it.
            ("/srv/pay/src/billing/charge.ts", None),
            (
                "/app/billing/charge.ts",
                Some("services/pay/src/billing/charge.ts"),
            ),
            ("charge.ts", Some("services/pay/src/billing/charge.ts")),
            ("/home/node/web/src/index.ts", Some("web/src/index.ts")),
            // Two end with it: not guessed at.
            ("/var/task/index.ts", None),
            ("/home/node/x/index.ts", None),
            ("/app/node_modules/express/index.js", None),
            ("/app/src/gone.ts", None),
        ] {
            assert_eq!(
                match_frame_to_repository_path(raw, &tree).as_deref(),
                path,
                "{raw}"
            );
        }
        assert_eq!(
            match_frame_to_repository_path("/app/src/index.ts", &[]),
            None
        );
    }

    #[test]
    fn a_frame_is_linked_to_its_line_on_whichever_host_holds_it() {
        let github = read(1, "GitHub", "", &["services/api/src/a b.ts", "readme.md"]);
        let gitlab = read(2, "GitLab", "https://gitlab.com/acme/web/", &["src/web.ts"]);
        let mut forgejo = read(
            3,
            "Forgejo",
            "https://codeberg.org/acme/jobs",
            &["jobs/run.go"],
        );
        forgejo.reference = "abc1234".to_string();
        forgejo.is_commit_pinned = true;
        assert_eq!(
            urls(
                &[
                    frame("/app/src/a b.ts", 12),
                    frame("/app/src/web.ts", 0),
                    frame("/app/jobs/run.go", 3),
                ],
                &[github, gitlab, forgejo]
            ),
            vec![
                "https://github.com/acme/app/blob/release%2F1/services/api/src/a%20b.ts#L12",
                "https://gitlab.com/acme/web/-/blob/release/1/src/web.ts",
                "https://codeberg.org/acme/jobs/src/commit/abc1234/jobs/run.go#L3",
            ]
        );
    }

    #[test]
    fn a_link_that_might_be_the_wrong_file_is_not_made() {
        let url = "https://gitlab.com/acme/a";
        // Found as well in two repositories.
        let twice = [
            read(1, "GitLab", url, &["src/index.ts"]),
            read(2, "GitLab", url, &["src/index.ts"]),
        ];
        assert!(urls(&[frame("/app/src/index.ts", 1)], &twice).is_empty());
        // The deeper match wins over a file of the same name.
        let deeper = [
            read(1, "GitLab", url, &["lib/index.ts"]),
            read(2, "GitLab", url, &["src/index.ts"]),
        ];
        assert_eq!(urls(&[frame("/app/src/index.ts", 1)], &deeper).len(), 1);
        // A name alone counts only when it is found once, in one repository.
        let one = [read(1, "GitLab", url, &["src/charge.ts"])];
        assert_eq!(urls(&[frame("/build/out/charge.ts", 1)], &one).len(), 1);
        let many = [read(1, "GitLab", url, &["src/charge.ts", "old/charge.ts"])];
        assert!(urls(&[frame("/build/out/charge.ts", 1)], &many).is_empty());
        assert!(urls(&[frame("/app/gone.ts", 1)], &one).is_empty());
    }

    #[test]
    fn a_link_says_the_ref_it_was_found_at_when_a_commit_was_asked_for() {
        let repositories = [read(1, "GitHub", "", &["src/a.ts"])];
        let links = match_frames(&[frame("/app/src/a.ts", 2)], &repositories, true);
        assert_eq!(links[0]["ref"], json!("release/1"));
        assert_eq!(links[0]["isCommitPinned"], json!(false));
        assert_eq!(links[0]["path"], json!("src/a.ts"));
        assert_eq!(links[0]["repositoryName"], json!("repository-1"));
        assert_eq!(
            read_commit_sha(Some(&json!(" ABCDEF1 "))).as_deref(),
            Some("abcdef1")
        );
        assert_eq!(read_commit_sha(Some(&json!("main"))), None);
    }
}
