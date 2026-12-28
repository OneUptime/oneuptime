//! An approved change, made only on the files its card was shown on (Node's
//! `holdToWhatTheCardShowed`, `writeHiddenValuesBack` and `commitHeldToTheRead`).
//!
//! Its files are read again on their branch: one that changed since the card, or can no longer
//! be read there, is not what was approved, so nothing is written. The commit is then held to
//! the versions this read found, so what somebody pushes in between is refused by the host, and
//! never written over.
//!
//! The model was shown what looks like a secret or personal data as a placeholder. Each one on a
//! line it kept as it was shown is written as the file has it there, in memory and for this
//! commit only: the change's arguments, the action's record, its result and the logs never hold
//! the values.

use ou_code_host::hosts::writes::{
    CodeHostCommitMade, CodeHostFileContent, CodeHostFileExpected, CodeHostFileWrite,
};
use serde_json::{Map, Value};
use tokio::time::{timeout_at, Instant};

use super::asked::AskedChange;
use super::on_branch::{deadline, read_versions};
use super::proposed_on::{Proposal, ProposedOn};
use super::seen::{git_blob_sha, see_file, version_fingerprints, VersionFingerprints};
use super::values::{holds_placeholder, restore};
use super::words::{changed_since_shown, values_not_written_back};
use crate::ask_ai::records_seen::RecordSeen;
use crate::code_task::writer::{NotCommitted, RepositoryWriter};
use crate::setup_actions::{ActionFailure, SetupActionContext};

/// A change whose files are the ones it was approved on.
pub(super) struct ApprovedChange<'a> {
    /// The change, its files as they are written: each hidden value back in them.
    pub(super) change: AskedChange<'a>,
    /// What its card was shown on; none where nobody keeps what the model was shown.
    proposed_on: Option<ProposedOn>,
    /// The version of each file on its branch, which the commit is held to.
    versions: Vec<CodeHostFileExpected>,
    fingerprints: VersionFingerprints,
}

impl<'a> ApprovedChange<'a> {
    /// Holds `change`, asked for with `args`, to what its card was shown on, and writes the
    /// hidden values back into its files.
    pub(super) async fn hold(
        mut change: AskedChange<'a>,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<Self, ActionFailure> {
        let proposed_on = match Proposal::read(args) {
            Proposal::On(proposed_on) => Some(proposed_on),
            Proposal::None if ctx.records_seen.is_none() => None,
            // Its files were compared with nothing, so nobody approved what it writes over.
            Proposal::None | Proposal::Unreadable => {
                return Err(moved(&change, &change.file_paths()));
            }
        };
        let fingerprints = version_fingerprints(&ctx.pool, &ctx.service).await?;
        let until = deadline();
        let paths = change.file_paths();
        let now = read_versions(
            &mut change.writer,
            &change.branch,
            paths,
            &fingerprints,
            until,
        )
        .await;
        if let Some(proposed_on) = &proposed_on {
            let changed = proposed_on.changed_since(&now.each);
            if !changed.is_empty() {
                return Err(moved(&change, &changed));
            }
        }
        let mut approved = Self {
            change,
            proposed_on,
            versions: now.versions,
            fingerprints,
        };
        approved.write_values_back(until).await?;
        Ok(approved)
    }

    /// Puts each hidden value back where a file holds a placeholder for it. One that cannot be
    /// put back is written as a placeholder only when the card said so.
    async fn write_values_back(&mut self, until: Instant) -> Result<(), ActionFailure> {
        let mut left = Vec::new();
        for file in &mut self.change.files {
            if !holds_placeholder(&file.content) {
                continue;
            }
            let version = self
                .versions
                .iter()
                .find(|version| version.file_path == file.file_path);
            let own = own_text(&mut self.change.writer, &self.change.branch, file, version);
            let is_whole = match timeout_at(until, own).await.ok().flatten() {
                Some(own) => {
                    let restored = restore(&file.content, &own.content);
                    let is_whole = restored.left.is_empty();
                    file.content = restored.content;
                    is_whole
                }
                None => false,
            };
            let was_said = self
                .proposed_on
                .as_ref()
                .is_some_and(|proposed_on| proposed_on.said_values_hidden(&file.file_path));
            if !is_whole && !was_said {
                left.push(file.file_path.clone());
            }
        }
        if left.is_empty() {
            return Ok(());
        }
        Err(ActionFailure::Conflict(values_not_written_back(
            self.change.kind,
            &self.change.branch,
            &left,
        )))
    }

    /// Commits the files to `branch_name`, held to the versions they were read in.
    pub(super) async fn commit(
        &mut self,
        branch_name: &str,
    ) -> Result<CodeHostCommitMade, ActionFailure> {
        let change = &mut self.change;
        let made = change
            .writer
            .commit_files(
                branch_name,
                &change.words.commit_message,
                &change.files,
                &self.versions,
            )
            .await;
        made.map_err(|refused| match refused {
            NotCommitted::FilesMoved { file_paths, .. } if file_paths.is_empty() => {
                moved(change, &change.file_paths())
            }
            NotCommitted::FilesMoved { file_paths, .. } => moved(change, &file_paths),
            NotCommitted::Failed(why) => ActionFailure::Failed(why),
        })
    }

    /// What the model has seen of the files once `commit_sha` wrote them to `branch_name`: all
    /// of each, as it is there (`getCodeFilesSeenFromWrite`).
    pub(super) fn seen(&self, branch_name: &str, commit_sha: &str) -> Vec<RecordSeen> {
        let repository_id = self.change.repository.id;
        self.change
            .files
            .iter()
            .filter_map(|file| {
                let blob = git_blob_sha(&file.content, Some(commit_sha));
                let version = self.fingerprints.of_blob(&blob);
                see_file(
                    repository_id,
                    branch_name,
                    &file.file_path,
                    Some(version),
                    None,
                )
            })
            .collect()
    }

    /// What its card said that it writes over unseen, for whoever reviews its pull request.
    pub(super) fn note_for_reviewer(&self) -> Option<String> {
        let proposed_on = self.proposed_on.as_ref()?;
        super::words::note_for_reviewer(&self.change.branch, &proposed_on.unseen)
    }
}

/// The refusal of a change whose files are no longer the ones it was approved on: the model is
/// told to read them again.
fn moved(change: &AskedChange<'_>, files: &[String]) -> ActionFailure {
    ActionFailure::Conflict(changed_since_shown(change.kind, &change.branch, files))
}

/// The text a file has on its branch in the version its commit is held to; none when it has no
/// such version, or cannot be read in it (`readFileTextHeldTo`). A file whose version could not
/// be read is taken as the branch has it.
async fn own_text(
    writer: &mut RepositoryWriter<'_>,
    branch: &str,
    file: &CodeHostFileWrite,
    version: Option<&CodeHostFileExpected>,
) -> Option<CodeHostFileContent> {
    let blob_sha = match version {
        Some(version) => Some(version.blob_sha.as_deref()?.trim().to_lowercase()),
        None => None,
    };
    let read = writer.file_content(branch, &file.file_path).await;
    let own = read
        .inspect_err(|why| {
            tracing::debug!(
                "{} was not read again to write its hidden values back: {why}",
                file.file_path
            );
        })
        .ok()
        .flatten()?;
    // The text of that very version: not one pushed since, nor one that is no text.
    blob_sha
        .is_none_or(|sha| git_blob_sha(&own.content, Some(&sha)) == sha)
        .then_some(own)
}
