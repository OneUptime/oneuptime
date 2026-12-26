//! WHO OWNS THE FILES A PROBLEM COMES FROM, as the CODEOWNERS file of their repository says
//! (Node's `CodeOwnersTriageContext`, #13184): the triage of an insight and the explanation of
//! an exception are written with the teams, the people and the addresses at hand, and keep
//! them, so a workflow or a script can send the work to the right team.
//!
//! - Only the repositories that whoever reads the answer may read, and that the AI rules allow,
//!   are looked at.
//! - Nothing here fails a triage or an explanation: a repository without the file, one that
//!   cannot be read, or a host that does not answer in time names nobody.

use std::time::Duration;

use ou_code_host::code_owners::owners_of_paths;
use ou_db_pg::{find_table, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::host::{RepositoryReaders, Tree};
use super::readiness::{repository_of_files, ResolvableRepository};
use super::stack_repository::IndexedFiles;
use crate::change_code::code_tool_repositories;

/// How long the triage of an insight waits for the code hosts.
pub(crate) const TRIAGE_WAITS: Duration = Duration::from_secs(30);
/// How long an explanation waits for them, which a person waits for.
pub(super) const EXPLANATION_WAITS: Duration = Duration::from_secs(10);

/// The most files named with their owners (`MAX_TRIAGE_CONTEXT_FILES`).
const MAX_FILES: usize = 10;
/// The most owners in one list (`MAX_TRIAGE_CONTEXT_HANDLES`).
const MAX_OWNERS: usize = 15;
/// The most files taken for one path that several of them end with.
const MAX_FILES_OF_A_PATH: usize = 3;

/// What an owner is, by how a code owners file writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerKind {
    Team,
    Person,
    Address,
}

impl OwnerKind {
    fn of(owner: &str) -> Self {
        match owner.strip_prefix('@') {
            None => Self::Address,
            Some(handle) if handle.contains('/') => Self::Team,
            Some(_) => Self::Person,
        }
    }
}

/// A file somebody owns.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OwnedFile {
    /// Its path in the repository.
    path: String,
    owners: Vec<String>,
}

/// The owners of a problem's files (`CodeOwnersTriageRouting`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOwners {
    repository_id: Uuid,
    /// The repository as its host names it: `acme/checkout`.
    repository: String,
    /// The code owners file that names them.
    code_owners_path: String,
    /// Each once, those of the most files first.
    owners: Vec<String>,
    files: Vec<OwnedFile>,
}

/// As many of `owners` as one list holds.
fn first(owners: &[String]) -> Vec<&str> {
    owners.iter().map(String::as_str).take(MAX_OWNERS).collect()
}

impl FileOwners {
    fn of_kind(&self, kind: OwnerKind) -> Vec<&str> {
        self.owners
            .iter()
            .map(String::as_str)
            .filter(|owner| OwnerKind::of(owner) == kind)
            .take(MAX_OWNERS)
            .collect()
    }

    /// The section of a prompt that names them (`formatCodeOwnersForTriageContext`): the teams
    /// and the people, then each file with its own, every text as `said` puts it. Addresses
    /// have no line: no model is told one.
    pub(crate) fn section(&self, said: impl Fn(&str) -> String) -> Vec<String> {
        let list = |owners: Vec<&str>| {
            let owners: Vec<String> = owners
                .into_iter()
                .map(&said)
                .filter(|owner| !owner.is_empty())
                .collect();
            owners.join(", ")
        };
        let mut lines = vec![
            "## Code owners (from CODEOWNERS)".to_string(),
            format!(
                "Repository: {} ({})",
                said(&self.repository),
                said(&self.code_owners_path)
            ),
        ];
        for (label, kind) in [
            ("Owning teams", OwnerKind::Team),
            ("Owning individuals", OwnerKind::Person),
        ] {
            let owners = list(self.of_kind(kind));
            if !owners.is_empty() {
                lines.push(format!("{label}: {owners}"));
            }
        }
        lines.push("Matched files:".to_string());
        for file in self.files.iter().take(MAX_FILES) {
            let owners = list(first(&file.owners));
            if !owners.is_empty() {
                lines.push(format!("- {}: {owners}", said(&file.path)));
            }
        }
        lines
    }

    fn kept(&self) -> Map<String, Value> {
        let files: Vec<Value> = self
            .files
            .iter()
            .take(MAX_FILES)
            .map(|file| json!({ "filePath": file.path, "owners": first(&file.owners) }))
            .collect();
        Map::from_iter([
            ("repositoryFullName".to_string(), json!(self.repository)),
            ("codeOwnersPath".to_string(), json!(self.code_owners_path)),
            ("owners".to_string(), json!(first(&self.owners))),
            (
                "userHandles".to_string(),
                json!(self.of_kind(OwnerKind::Person)),
            ),
            (
                "teamHandles".to_string(),
                json!(self.of_kind(OwnerKind::Team)),
            ),
            (
                "emails".to_string(),
                json!(self.of_kind(OwnerKind::Address)),
            ),
            ("matchedFiles".to_string(), Value::Array(files)),
        ])
    }

    /// As the explanation of an exception keeps them (`ExceptionExplanationCodeOwners`).
    pub fn to_json(&self) -> Value {
        Value::Object(self.kept())
    }

    /// As an insight keeps them (`CodeOwnersInsightEvidence`): with the repository's id.
    pub(crate) fn to_evidence(&self) -> Value {
        let mut kept = self.kept();
        let id = json!(self.repository_id.to_string());
        kept.insert("codeRepositoryId".to_string(), id);
        Value::Object(kept)
    }
}

/// Who owns the files of a problem, asked for whoever reads the answer.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OwnersAsk<'a> {
    pub(crate) project_id: Uuid,
    /// The files, as a stack trace or a finding names them.
    pub(crate) paths: &'a [String],
    /// The service they run in, which names the repository where its files do not.
    pub(crate) service_name: Option<&'a str>,
    /// What whoever reads the answer may read.
    pub(crate) props: &'a InteractionProps,
    /// How long the code hosts are waited for.
    pub(crate) within: Duration,
}

/// The owners of the files `ask` names (`resolveForPaths`), read with `readers`: none when
/// nobody can be named, whatever the reason.
pub(crate) async fn owners_of_files(
    readers: &RepositoryReaders,
    ask: OwnersAsk<'_>,
) -> Option<FileOwners> {
    if ask.paths.is_empty() || !readers.may_read_any() {
        return None;
    }
    let project_id = ask.project_id;
    match tokio::time::timeout(ask.within, look_up(readers, ask)).await {
        Ok(Ok(owners)) => owners,
        Ok(Err(why)) => {
            tracing::debug!(%project_id, "the code owners of a problem's files were not read: {why}");
            None
        }
        Err(_) => {
            tracing::debug!(%project_id, "the code owners of a problem's files were not read in time");
            None
        }
    }
}

async fn look_up(
    readers: &RepositoryReaders,
    ask: OwnersAsk<'_>,
) -> Result<Option<FileOwners>, String> {
    let project_id = ask.project_id;
    let db = readers.service();
    // As the reader: a repository they may not read is not looked at.
    let mut repositories = code_tool_repositories(db, project_id, ask.props, None)
        .await
        .map_err(|error| error.to_string())?
        .readable;
    repositories.retain(|repository| readers.may_read(repository.id));
    let resolvable: Vec<ResolvableRepository> = repositories
        .iter()
        .map(|repository| ResolvableRepository {
            id: repository.id,
            name: repository.name.clone().unwrap_or_default(),
            organization_name: repository.organization_name.clone().unwrap_or_default(),
            repository_name: repository.repository_name.clone().unwrap_or_default(),
        })
        .collect();
    let found = if resolvable.len() == 1 && is_only_repository(db, project_id).await? {
        resolvable.first().map(|only| only.id)
    } else {
        let (paths, service) = (ask.paths, ask.service_name);
        repository_of_files(db, readers, project_id, paths, service, &resolvable)
            .await
            .map_err(|error| error.to_string())?
    };
    let Some(repository) = repositories
        .into_iter()
        .find(|repository| Some(repository.id) == found)
    else {
        return Ok(None);
    };
    let Some((code_owners_path, code_owners)) =
        readers.code_owners_file(project_id, &repository).await?
    else {
        return Ok(None);
    };
    let tree = readers
        .code_tree(project_id, &repository)
        .await
        .unwrap_or_else(|why| {
            tracing::debug!(%project_id, "{why}");
            Tree::default()
        });
    let paths = files_of_paths(ask.paths, &tree);
    let named = owners_of_paths(&code_owners, &paths);
    if named.owners.is_empty() {
        return Ok(None);
    }
    let owned = |owners: Vec<&str>| owners.into_iter().map(str::to_string).collect();
    let full_name = [&repository.organization_name, &repository.repository_name]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("/");
    Ok(Some(FileOwners {
        repository_id: repository.id,
        repository: match full_name.is_empty() {
            true => repository.name.unwrap_or_default(),
            false => full_name,
        },
        code_owners_path,
        owners: owned(named.owners),
        files: named
            .files
            .into_iter()
            .map(|(path, owners)| OwnedFile {
                path,
                owners: owned(owners),
            })
            .collect(),
    }))
}

/// Whether everything the project runs is from the one repository it has. One that is left
/// because the others may not be read is only looked at for files it holds.
async fn is_only_repository(db: &PgService, project_id: Uuid) -> Result<bool, String> {
    let table = find_table("CodeRepository").ok_or("CodeRepository is no table")?;
    let query = Map::from_iter([("projectId".to_string(), json!(project_id.to_string()))]);
    let connected = db
        .count_by(table, query, Some(2), &InteractionProps::root(), false)
        .await
        .map_err(|error| error.to_string())?;
    Ok(connected.count == 1)
}

/// The files of the repository that `paths` name (`mapCandidatePathsToTreePaths`), each named as
/// it ran: `src/cart.ts` for `services/checkout/src/cart.ts`. A name alone counts when one file
/// has it. The paths themselves when none of them is among the repository's files, as a build's
/// are not, or when those were not read.
fn files_of_paths(paths: &[String], tree: &[String]) -> Vec<String> {
    let files = IndexedFiles::of(tree);
    let mut found: Vec<String> = Vec::new();
    for path in paths {
        let Some((named, segments)) = files.longest_tree_match(path) else {
            continue;
        };
        if named.contains(path) {
            found.push(path.clone());
        } else if segments > 1 || named.len() == 1 {
            found.extend(named.into_iter().take(MAX_FILES_OF_A_PATH));
        }
    }
    match found.is_empty() {
        true => paths.to_vec(),
        false => found,
    }
}

#[cfg(test)]
#[path = "file_owners_tests.rs"]
mod tests;
