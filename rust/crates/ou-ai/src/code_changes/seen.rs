//! Which files of a repository OneUptime AI has seen, in which version and how much of each,
//! and what a change that writes a file whole would undo that it never saw (Node's
//! `CodeFileSeen.ts`, and the versions of `CodeFilesSeen.ts`).
//!
//! A read keeps the version of the file it showed, and a commit the version it wrote, each with
//! the answer's citation and never by anything the model says. Before a change is made, each
//! file is read again on the branch it lands on and compared.

use hex::encode;
use ou_base_api::signing_key::token_signing_key;
use ou_crypto::{derive_purpose_key, hmac_sha256_hex};
use ou_db_pg::{DbError, PgService};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use super::lines::{not_shown, shown_together};
use super::values::PlaceholderWritten;
use crate::ask_ai::records_seen::{
    LineRange, LinesShown, RecordPartSeen, RecordSeen, RecordSeenType,
};
use crate::tool_serialize::js_trim;

/// What the key of the fingerprints is derived for (`VERSION_FINGERPRINT_KEY_LABEL`).
const VERSION_FINGERPRINT_KEY_LABEL: &str = "code-file-version-fingerprint";
/// 64 bits: enough to tell a version of a file from another (`VERSION_FINGERPRINT_LENGTH`).
const VERSION_FINGERPRINT_LENGTH: usize = 16;
/// The one part a file's record has: its version (`CODE_FILE_VERSION_PART`).
const VERSION_PART: &str = "version";
/// The longest a file's record may be named by (`MAX_RECORD_ID_LENGTHS`).
const MAX_RECORD_ID_LENGTH: usize = 2048;

/// Makes the fingerprint that a file's version is kept by, with a key of the installation's own
/// for this alone (`fingerprintCodeFileVersion`): a conversation is kept, and the plain git blob
/// of a short secret file could be worked back to its text.
#[derive(Clone)]
pub(crate) struct VersionFingerprints {
    key: [u8; 32],
}

impl VersionFingerprints {
    /// By the key the installation signs with (`TokenSigningKey`).
    pub(crate) fn new(signing_key: &str) -> Self {
        Self {
            key: derive_purpose_key(signing_key, VERSION_FINGERPRINT_KEY_LABEL),
        }
    }

    /// The fingerprint of the version with this git blob.
    pub(crate) fn of_blob(&self, blob_sha: &str) -> String {
        let version = format!("blob\0{}", blob_sha.trim().to_lowercase());
        let mut fingerprint = hmac_sha256_hex(&self.key, version.as_bytes());
        fingerprint.truncate(VERSION_FINGERPRINT_LENGTH);
        fingerprint
    }
}

/// The fingerprints of this installation.
pub(crate) async fn version_fingerprints(
    pool: &PgPool,
    service: &PgService,
) -> Result<VersionFingerprints, DbError> {
    let key = token_signing_key(pool, Some(service.encryption_secret())).await?;
    Ok(VersionFingerprints::new(&key))
}

/// The git blob of a file's text, as git names it: what a commit of it writes to the host, which
/// keeps the bytes it is sent (`getGitBlobSha`). A repository whose commits have 64 digits names
/// its blobs by SHA-256 (`getGitObjectFormat`).
pub(crate) fn git_blob_sha(content: &str, commit_sha: Option<&str>) -> String {
    let header = format!("blob {}\0", content.len());
    match commit_sha.is_some_and(|sha| sha.trim().len() == 64) {
        true => encode(
            Sha256::new()
                .chain_update(header)
                .chain_update(content)
                .finalize(),
        ),
        false => encode(
            Sha1::new()
                .chain_update(header)
                .chain_update(content)
                .finalize(),
        ),
    }
}

/// `normalizeCodeFilePath`: a path as the repository names it.
pub(crate) fn normalize_file_path(path: &str) -> String {
    js_trim(path).trim_start_matches('/').to_string()
}

/// `normalizeCodeBranchName`: a branch's name, trimmed, without a `refs/heads/` before it.
pub(crate) fn normalize_branch_name(name: &str) -> String {
    let trimmed = js_trim(name);
    trimmed
        .strip_prefix("refs/heads/")
        .unwrap_or(trimmed)
        .to_string()
}

/// What a file on a branch is kept by, `<repository>:<branch>:<path>` (`getCodeFileRecordId`).
/// None for one that cannot be kept, which only leaves less known.
fn record_id(repository_id: Uuid, branch: &str, file_path: &str) -> Option<String> {
    if branch.is_empty()
        || branch.contains(':')
        || js_trim(branch) != branch
        || file_path.is_empty()
    {
        return None;
    }
    let id = format!("{repository_id}:{branch}:{file_path}");
    (id.encode_utf16().count() <= MAX_RECORD_ID_LENGTH).then_some(id)
}

/// The record of one file on one branch (`seeCodeFile`): the version seen, none where there was
/// no file, and the lines of it that were shown when those are not all.
pub(crate) fn see_file(
    repository_id: Uuid,
    branch: &str,
    file_path: &str,
    fingerprint: Option<String>,
    lines_shown: Option<LinesShown>,
) -> Option<RecordSeen> {
    let lines_shown = lines_shown.filter(|_| fingerprint.is_some());
    Some(RecordSeen {
        record_type: RecordSeenType::CodeFile,
        record_id: record_id(
            repository_id,
            &normalize_branch_name(branch),
            &normalize_file_path(file_path),
        )?,
        revision: 0,
        parts: fingerprint
            .map(|fingerprint| RecordPartSeen {
                id: VERSION_PART.to_string(),
                fingerprint: Some(fingerprint),
            })
            .into_iter()
            .collect(),
        is_partial: None,
        lines_shown,
        from_earlier_answer: None,
        from_left_out_result: None,
    })
}

/// What is at a path on the branch a change writes to, as it is read now (`CodeFileOnBranch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileNow {
    /// A file, by the fingerprint of its version.
    File(String),
    /// No file.
    Absent,
    /// It could not be read there: why, in English.
    Unreadable(String),
}

/// What a change would undo of a file that OneUptime AI never saw as the branch has it
/// (`CodeFileUnseen`, with what `CodeFileUnseenFinding` says of each).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "unseen", rename_all_fields = "camelCase")]
pub(crate) enum Unseen {
    /// Its version writes a placeholder where a value was hidden from it. Said of what the
    /// change writes, so beside any of the others.
    ValuesHidden {
        /// Each placeholder it holds more often than the file on the branch does.
        #[serde(default)]
        placeholders_written: Vec<PlaceholderWritten>,
        /// The branch's file could not be read, so none of its own were counted.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        branch_text_not_read: bool,
    },
    /// It changed on the branch after it was last seen there.
    ChangedSinceRead,
    /// It was seen on other branches only, and is different on this one.
    ReadOnAnotherBranch {
        /// The one it was last seen on.
        read_on_branch: String,
    },
    /// The branch has it, and it was never seen.
    NotRead,
    /// This version was seen in an earlier answer only, and its text is no longer in hand.
    ReadInEarlierAnswer,
    /// This version was read earlier in this answer, and its text was left out since.
    ReadEarlierInThisAnswer,
    /// Every line of this version was read, and some are no longer in hand.
    PartNoLongerInHand {
        /// How many lines the file has.
        line_count: usize,
        /// Those that are no longer in hand.
        lines_no_longer_in_hand: Vec<LineRange>,
    },
    /// Only some lines of this version were read.
    ReadInPart {
        /// How many lines the file has.
        line_count: usize,
        /// Those never read.
        lines_not_read: Vec<LineRange>,
        /// Those read, and no longer in hand.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        lines_no_longer_in_hand: Vec<LineRange>,
    },
    /// The branch could not be read, so nothing can be said of it.
    NotChecked,
}

impl Unseen {
    /// Its place among the reasons, the most important first (`ORDER_OF_IMPORTANCE`).
    pub(crate) fn importance(&self) -> usize {
        match self {
            Self::ValuesHidden { .. } => 0,
            Self::ChangedSinceRead => 1,
            Self::ReadOnAnotherBranch { .. } => 2,
            Self::NotRead => 3,
            Self::ReadInEarlierAnswer => 4,
            Self::ReadEarlierInThisAnswer => 5,
            Self::PartNoLongerInHand { .. } => 6,
            Self::ReadInPart { .. } => 7,
            Self::NotChecked => 8,
        }
    }

    /// The lines that were read and are no longer in hand (`getLinesNoLongerInHand`).
    pub(crate) fn no_longer_in_hand(&self) -> &[LineRange] {
        match self {
            Self::PartNoLongerInHand {
                lines_no_longer_in_hand,
                ..
            }
            | Self::ReadInPart {
                lines_no_longer_in_hand,
                ..
            } => lines_no_longer_in_hand,
            _ => &[],
        }
    }

    /// Whether it is of text that was read and is no longer in hand, in whole or in part
    /// (`isTextNoLongerInHand`).
    pub(crate) fn is_no_longer_in_hand(&self) -> bool {
        matches!(
            self,
            Self::ReadInEarlierAnswer | Self::ReadEarlierInThisAnswer
        ) || !self.no_longer_in_hand().is_empty()
    }
}

/// One file, and what a change would undo of it (`CodeFileUnseenFinding`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Finding {
    /// The file.
    pub(crate) file_path: String,
    /// What is unseen of it.
    #[serde(flatten)]
    pub(crate) unseen: Unseen,
}

/// What was last seen of a file on one branch (`CodeFileView`).
struct FileView {
    branch: String,
    /// The version; none where there was no such file.
    fingerprint: Option<String>,
    /// The lines of that version shown there since another was last seen there; none for all.
    lines_shown: Option<LinesShown>,
}

/// Which of the records a view is of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Of {
    /// All of them.
    Every,
    /// Those whose text the model still has: this answer's, not left out since.
    InHand,
    /// This answer's, whether left out since or not.
    ThisAnswer,
}

/// What was last seen of a file on each branch, the latest last (`getCodeFileViews`).
fn file_views(
    records: &[RecordSeen],
    repository_id: Uuid,
    file_path: &str,
    of: Of,
) -> Vec<FileView> {
    let repository_id = repository_id.to_string();
    let mut views: Vec<FileView> = Vec::new();
    for record in records {
        let is_earlier = record.from_earlier_answer == Some(true);
        if record.record_type != RecordSeenType::CodeFile
            || record.is_partial == Some(true)
            || (of == Of::ThisAnswer && is_earlier)
        {
            continue;
        }
        let mut address = record.record_id.splitn(3, ':');
        let (Some(repository), Some(branch), Some(path)) =
            (address.next(), address.next(), address.next())
        else {
            continue;
        };
        if !repository.eq_ignore_ascii_case(&repository_id) || path != file_path {
            continue;
        }
        let fingerprint = record
            .parts
            .iter()
            .find(|part| part.id == VERSION_PART)
            .and_then(|part| part.fingerprint.clone());
        let at = views.iter().position(|view| view.branch == branch);
        // Text no longer in hand shows no lines, but the model did see that version there: a view
        // of another version is no longer the last.
        if of == Of::InHand && !record.is_in_hand() {
            if let Some(at) = at.filter(|at| views[*at].fingerprint != fingerprint) {
                views.remove(at);
            }
            continue;
        }
        let before = at.map(|at| views.remove(at));
        let lines_shown = match before {
            _ if fingerprint.is_none() => None,
            Some(before) if before.fingerprint == fingerprint => {
                shown_together(before.lines_shown.as_ref(), record.lines_shown.as_ref())
            }
            _ => record.lines_shown.clone(),
        };
        views.push(FileView {
            branch: branch.to_string(),
            fingerprint,
            lines_shown,
        });
    }
    views
}

/// What the views of one version show of it together, on whichever branch: one version is the
/// same lines everywhere. None when none is of that version (`getLinesOfVersion`).
fn lines_of_version(views: &[FileView], fingerprint: &str) -> Option<Option<LinesShown>> {
    views
        .iter()
        .filter(|view| view.fingerprint.as_deref() == Some(fingerprint))
        .map(|view| view.lines_shown.clone())
        .reduce(|one, other| shown_together(one.as_ref(), other.as_ref()))
}

/// What the model does not have in front of it of a version it saw, to write it whole
/// (`findLinesNotInHand`).
fn find_not_in_hand(
    every: &[FileView],
    in_hand: &[FileView],
    this_answer: &[FileView],
    fingerprint: &str,
) -> Option<Unseen> {
    let Some(held) = lines_of_version(in_hand, fingerprint) else {
        return Some(match lines_of_version(this_answer, fingerprint) {
            Some(_) => Unseen::ReadEarlierInThisAnswer,
            None => Unseen::ReadInEarlierAnswer,
        });
    };
    // Every line of it is in hand.
    let held = held?;
    // What was ever read of it, in hand or not: none for all of it.
    let ever = match lines_of_version(every, fingerprint) {
        Some(ever) => shown_together(ever.as_ref(), Some(&held)),
        None => Some(held.clone()),
    };
    let line_count = ever
        .as_ref()
        .map_or(held.line_count, |ever| ever.line_count);
    let lines_not_read = ever.map_or_else(Vec::new, |ever| not_shown(line_count, &ever.ranges));
    let known: Vec<LineRange> = held.ranges.iter().chain(&lines_not_read).copied().collect();
    let lines_no_longer_in_hand = not_shown(line_count, &known);
    if !lines_not_read.is_empty() {
        return Some(Unseen::ReadInPart {
            line_count,
            lines_not_read,
            lines_no_longer_in_hand,
        });
    }
    (!lines_no_longer_in_hand.is_empty()).then_some(Unseen::PartNoLongerInHand {
        line_count,
        lines_no_longer_in_hand,
    })
}

/// What writing a file whole on `branch` would undo that was never seen, when the branch has it
/// as `now`; none for nothing (`findCodeFileUnseen`). The last view of it on that branch decides;
/// with none, the file must be a version that was seen on another.
pub(crate) fn find_unseen(
    records: &[RecordSeen],
    repository_id: Uuid,
    branch: &str,
    file_path: &str,
    now: &FileNow,
) -> Option<Unseen> {
    let now = match now {
        FileNow::File(fingerprint) => Some(fingerprint.as_str()),
        FileNow::Absent => None,
        FileNow::Unreadable(_) => return Some(Unseen::NotChecked),
    };
    let views = |of: Of| file_views(records, repository_id, file_path, of);
    let every = views(Of::Every);
    let here = every.iter().find(|view| view.branch == branch);
    if here.is_some_and(|here| here.fingerprint.as_deref() != now) {
        return Some(Unseen::ChangedSinceRead);
    }
    // Not on the branch: the change adds it, and undoes nothing.
    let now = now?;
    if lines_of_version(&every, now).is_some() {
        return find_not_in_hand(&every, &views(Of::InHand), &views(Of::ThisAnswer), now);
    }
    let last = every.iter().rev().find(|view| view.fingerprint.is_some());
    Some(
        last.map_or(Unseen::NotRead, |view| Unseen::ReadOnAnotherBranch {
            read_on_branch: view.branch.clone(),
        }),
    )
}

#[cfg(test)]
#[path = "seen_tests.rs"]
mod tests;
