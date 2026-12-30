//! WHICH COMMITS MOST LIKELY BROKE WHAT FAILS (Node's `SuspectCommitAttributor`): those that
//! changed the lines, or the files, that the stack traces around an investigated record name. The
//! traces are the record's own and those of the exceptions that came with a change; the commits
//! are read from the host of the repository the change shipped from ([`crate::suspect_commits`]).
//!
//! The report is read by everyone who may see the record, and the project's AI rules may name the
//! repositories an investigation reads: any other repository is neither read nor named.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_code_host::allowance::{is_code_repository_allowed, CodeRepositoryAllowance};
use ou_db_pg::DbError;
use serde_json::json;
use uuid::Uuid;

use super::changes::{is_suspect, Relation};
use super::{Reads, Subject};
use crate::ai_memory::MemorySubjectKind;
use crate::ai_rules::{code_repository_allowance, RuleEntity};
use crate::change_code::{
    installed_code_host_commits, parse_repository_address, readable_code_repositories,
    repository_named_by_service, CodeToolRepository,
};
use crate::code_reads::installed_repository_readers;
use crate::code_task::readiness::resolve_repository_for_exception;
use crate::code_task::RepositoryReaders;
use crate::recent_changes::RecentChange;
use crate::suspect_commits::{
    attribute_from_code_host, attribution_targets_of_stack_trace,
    format_suspect_commits_for_prompt, normalize_commit_sha, AttributionInput, AttributionTarget,
    RankedSuspectCommit, MAX_ATTRIBUTION_TARGETS,
};

/// The changes around the record, the suspects first, as far as they say which code is new.
#[derive(Debug, Clone, Copy)]
pub(super) struct Shipped<'a> {
    pub(super) changes: &'a [(Relation, RecentChange)],
    /// The names of their services.
    pub(super) services: &'a HashMap<Uuid, String>,
    /// The time they were looked for in.
    pub(super) window: (DateTime<Utc>, DateTime<Utc>),
}

/// The commit that a change deployed, and the one it replaced.
#[derive(Debug)]
struct Deploy<'a> {
    change: &'a RecentChange,
    commit: String,
    replaced: Option<String>,
}

/// The commits, the likeliest first, each on a line; none when no trace says what failed, or when
/// their host cannot be read.
pub(super) async fn lines(
    reads: &Reads<'_>,
    subject: &Subject,
    shipped: Shipped<'_>,
) -> Vec<String> {
    let commits = find(reads, subject, shipped).await;
    let commits = commits.unwrap_or_else(|error| {
        tracing::warn!(subject_id = %subject.id, "AI: could not read which commits changed what fails; investigating without: {error}");
        Vec::new()
    });
    format_suspect_commits_for_prompt(&commits)
}

async fn find(
    reads: &Reads<'_>,
    subject: &Subject,
    shipped: Shipped<'_>,
) -> Result<Vec<RankedSuspectCommit>, String> {
    let traces = traces(subject, shipped.changes);
    let targets = targets_in(&traces);
    let (Some(commits), Some(readers)) = (
        installed_code_host_commits(),
        installed_repository_readers(),
    ) else {
        return Ok(Vec::new());
    };
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let readable = readable_repositories(reads, subject).await;
    let readable = readable.map_err(|error| error.to_string())?;
    if readable.is_empty() {
        return Ok(Vec::new());
    }
    let allowance = CodeRepositoryAllowance {
        is_every_repository: false,
        repository_ids: readable.iter().map(|one| one.id.to_string()).collect(),
    };
    let (commits, readers) = (
        commits.held_to(allowance.clone()),
        readers.held_to(allowance),
    );
    let deploy = deploy_in(shipped.changes);
    let service = deploy.as_ref().and_then(|deploy| deploy.change.service_id);
    let service = service.and_then(|id| shipped.services.get(&id));
    let traces = traces.join("\n");
    let repository = repository_of(
        reads,
        &readers,
        &readable,
        deploy.as_ref(),
        service.map(String::as_str),
        &traces,
    );
    let repository = repository.await.map_err(|error| error.to_string())?;
    let Some(repository) = repository else {
        return Ok(Vec::new());
    };
    let history = commits.open_reader_for_repository(reads.project_id, repository.id);
    let Some(history) = history.await.map_err(|error| error.to_string())? else {
        return Ok(Vec::new());
    };
    // Without its files, the paths of the traces are taken as they are.
    let files = readers.code_tree(reads.project_id, repository).await;
    let files = files.inspect_err(|why| tracing::debug!(%why, "AI: attributing without them"));
    let files = files.ok();
    let commit = deploy.as_ref().map(|deploy| deploy.commit.as_str());
    let name = repository.full_name();
    let input = AttributionInput {
        targets: &targets,
        commit_sha: commit,
        fallback_ref: Some(repository.main_branch_name.as_deref().unwrap_or("main")),
        deploy_commit_sha: commit,
        previous_deploy_commit_sha: deploy
            .as_ref()
            .and_then(|deploy| deploy.replaced.as_deref()),
        tree_paths: files.as_ref().map(|files| files.as_slice()),
        repository_label: Some(&name),
        reference_time: Some(subject.created_at),
        deploy_window_start: Some(shipped.window.0),
        deploy_window_end: Some(shipped.window.1),
        ..AttributionInput::default()
    };
    let attributed = attribute_from_code_host(&input, history.as_ref()).await;
    Ok(attributed.suspect_commits)
}

/// The stack traces that say what fails: the record's own, then those of the exceptions that came
/// with a change.
fn traces<'a>(subject: &'a Subject, changes: &'a [(Relation, RecentChange)]) -> Vec<&'a str> {
    let impacts = changes
        .iter()
        .filter_map(|(_, change)| change.impact.as_ref());
    let exceptions = impacts.flat_map(|impact| &impact.new_exception_types);
    let traces = exceptions.filter_map(|exception| exception.stack_trace.as_deref());
    std::iter::once(subject.description.as_str())
        .chain(traces)
        .collect()
}

/// The lines of the project's own code that the traces name, each once.
fn targets_in(traces: &[&str]) -> Vec<AttributionTarget> {
    let mut seen = HashSet::new();
    let traces = traces.iter().copied();
    let named = traces.flat_map(|trace| attribution_targets_of_stack_trace(Some(trace), &[]));
    named
        .filter(|target| seen.insert((target.file_path.clone(), target.line_number)))
        .take(MAX_ATTRIBUTION_TARGETS)
        .collect()
}

/// The repositories the investigation may read, whose readers all may see them.
async fn readable_repositories(
    reads: &Reads<'_>,
    subject: &Subject,
) -> Result<Vec<CodeToolRepository>, DbError> {
    let props = reads.audience.read_props();
    let mut readable = readable_code_repositories(reads.db, reads.project_id, &props).await?;
    if !readable.is_empty() {
        let entity = match subject.kind {
            MemorySubjectKind::Incident => RuleEntity::Incident,
            MemorySubjectKind::Alert => RuleEntity::Alert,
        };
        let allowed =
            code_repository_allowance(reads.pool, reads.project_id, entity, subject.id).await;
        readable.retain(|repository| {
            is_code_repository_allowed(Some(&allowed), Some(&json!(repository.id.to_string())))
        });
    }
    Ok(readable)
}

/// The change whose code most likely runs now: the first suspect that says its commit, else the
/// first on what the record is linked to, else any.
fn deploy_in(changes: &[(Relation, RecentChange)]) -> Option<Deploy<'_>> {
    let commit_of =
        |change: &RecentChange| normalize_commit_sha(change.fields.commit_sha.as_deref());
    let deploys: Vec<(Relation, &RecentChange, String)> = changes
        .iter()
        .filter_map(|(relation, change)| Some((*relation, change, commit_of(change)?)))
        .collect();
    let suspect = deploys.iter().find(|(_, change, _)| is_suspect(change));
    let linked = || {
        let mut deploys = deploys.iter();
        deploys.find(|(relation, _, _)| *relation == Relation::Linked)
    };
    let &(_, change, ref commit) = suspect.or_else(linked).or(deploys.first())?;
    let before = deploys.iter().filter(|(_, other, sha)| {
        other.service_id.is_some()
            && other.service_id == change.service_id
            && other.time < change.time
            && sha != commit
    });
    Some(Deploy {
        change,
        commit: commit.clone(),
        replaced: before
            .max_by_key(|(_, other, _)| other.time)
            .map(|(_, _, sha)| sha.clone()),
    })
}

/// The one of the `readable` repositories that holds what fails: the one the change says it
/// shipped from, else the one with the files of `traces`, else the one named like its service.
async fn repository_of<'a>(
    reads: &Reads<'_>,
    readers: &RepositoryReaders,
    readable: &'a [CodeToolRepository],
    deploy: Option<&Deploy<'_>>,
    service: Option<&str>,
    traces: &str,
) -> Result<Option<&'a CodeToolRepository>, DbError> {
    let address = deploy.and_then(|deploy| deploy.change.fields.repository_url.as_deref());
    if let Some(address) = parse_repository_address(address) {
        let shipped_from = readable.iter().find(|one| one.is_at(&address));
        if shipped_from.is_some() {
            return Ok(shipped_from);
        }
    }
    let project = reads.project_id;
    let with_files =
        resolve_repository_for_exception(reads.db, readers, project, traces, &[]).await?;
    let id = match with_files {
        Some(found) => Some(found.id),
        None => repository_named_by_service(reads.db, project, service).await?,
    };
    Ok(readable.iter().find(|one| Some(one.id) == id))
}
