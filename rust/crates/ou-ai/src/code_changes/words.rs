//! What is said of a change of code that would write over what OneUptime AI never saw: on its
//! card for the person who decides, to the model when nobody is asked and the change is not
//! made, and in the pull request for whoever reviews it (Node's `CodeFilesSeen.ts` and
//! `CodeChangeReviewerNote.ts`).
//!
//! A line of the card, and why an action was not made, is a sentence the Dashboard has in each
//! of its languages (`Types/AI/AIActionWords.ts`): word for word the same here.

use std::collections::BTreeMap;

use ou_markdown::escape::markdown_code_span;

use super::lines::{
    describe_line_count, describe_line_ranges, describe_lines_pronoun, english_list,
};
use super::seen::{FileNow, Finding, Unseen};
use super::values::PlaceholderWritten;
use crate::setup_actions::words::{
    list, term_in_sentence, text, PluralTemplate, Sentence, SentenceValue,
};

/// The most files a line of the card names; the rest it counts (`MAX_FILES_NAMED_ON_CARD`).
const MAX_FILES_NAMED: usize = 3;
/// The longest a path or a branch is written on the card (`MAX_NAME_LENGTH_ON_CARD`).
const MAX_NAME_LENGTH: usize = 80;
/// The files a line counts rather than names, last in its list (`moreFiles`).
const MORE_FILES: PluralTemplate = PluralTemplate {
    one: "{{count}} more file",
    other: "{{count}} more files",
};
/// Where files were read, when that was on several branches (`AI_ACTION_TERMS.anotherBranch`).
const ANOTHER_BRANCH: &str = "another branch";

/// Which change of code is spoken of (`CodeChangeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChangeKind {
    /// A commit to a branch that is there.
    Commit,
    /// A pull request, or a merge request, from a branch of its own.
    PullRequest,
}

impl ChangeKind {
    /// The action that makes it, by its name.
    pub(super) fn action(self) -> &'static str {
        match self {
            Self::Commit => "commit_code_to_branch",
            Self::PullRequest => "open_code_pull_request",
        }
    }
}

/// The card's line of files of this kind (`AI_ACTION_PLURAL_LINES.codeFiles*`).
fn card_line(unseen: &Unseen) -> PluralTemplate {
    let (one, other) = match unseen {
        Unseen::ValuesHidden { .. } => (
            "Values that look like secrets or personal data were hidden from Ask AI, and its version of this file writes placeholders in their place: {{files}}.",
            "Values that look like secrets or personal data were hidden from Ask AI, and its versions of these {{count}} files write placeholders in their place: {{files}}.",
        ),
        Unseen::ChangedSinceRead => (
            "This file changed on {{branch}} after Ask AI read it, and Ask AI's version undoes that change: {{files}}.",
            "These {{count}} files changed on {{branch}} after Ask AI read them, and Ask AI's versions undo those changes: {{files}}.",
        ),
        Unseen::ReadOnAnotherBranch { .. } => (
            "Ask AI read this file on {{readBranch}}, but it is different on {{branch}}, so Ask AI's version may undo changes made there: {{files}}.",
            "Ask AI read these {{count}} files on {{readBranch}}, but they are different on {{branch}}, so Ask AI's versions may undo changes made there: {{files}}.",
        ),
        Unseen::NotRead => (
            "Ask AI wrote this file without reading it, and it replaces the one on {{branch}}: {{files}}.",
            "Ask AI wrote these {{count}} files without reading them, and they replace the ones on {{branch}}: {{files}}.",
        ),
        Unseen::ReadInEarlierAnswer => (
            "Ask AI read this file in an earlier answer and no longer has its text, and its version replaces all of it: {{files}}.",
            "Ask AI read these {{count}} files in an earlier answer and no longer has their text, and its versions replace all of them: {{files}}.",
        ),
        Unseen::ReadEarlierInThisAnswer => (
            "Ask AI read this file earlier in this answer and no longer has its text, and its version replaces all of it: {{files}}.",
            "Ask AI read these {{count}} files earlier in this answer and no longer has their text, and its versions replace all of them: {{files}}.",
        ),
        Unseen::PartNoLongerInHand { .. } => (
            "Ask AI read this file and no longer has part of its text, and its version replaces all of it: {{files}}.",
            "Ask AI read these {{count}} files and no longer has part of their text, and its versions replace all of them: {{files}}.",
        ),
        Unseen::ReadInPart { .. } => (
            "Ask AI read only part of this file, and its version replaces all of it: {{files}}.",
            "Ask AI read only part of these {{count}} files, and its versions replace all of them: {{files}}.",
        ),
        Unseen::NotChecked => (
            "OneUptime could not check this file on {{branch}} against what Ask AI read: {{files}}.",
            "OneUptime could not check these {{count}} files on {{branch}} against what Ask AI read: {{files}}.",
        ),
    };
    PluralTemplate { one, other }
}

/// Why a change was not made where nobody is asked (`AI_ACTION_CODE_NOT_MADE`).
fn not_made(kind: ChangeKind, unseen: &Unseen) -> &'static str {
    let (not_committed, not_opened) = match unseen {
        Unseen::ValuesHidden { .. } => (
            "Not committed: Ask AI's version of a file writes placeholders in place of values hidden from it.",
            "Not opened: Ask AI's version of a file writes placeholders in place of values hidden from it.",
        ),
        Unseen::ChangedSinceRead => (
            "Not committed: a file changed on the branch after Ask AI read it.",
            "Not opened: a file changed on the default branch after Ask AI read it.",
        ),
        Unseen::ReadOnAnotherBranch { .. } => (
            "Not committed: Ask AI read a file on another branch, and it is different on this one.",
            "Not opened: Ask AI read a file on another branch, and it is different on the default branch.",
        ),
        Unseen::NotRead => (
            "Not committed: Ask AI had not read a file the commit replaces.",
            "Not opened: Ask AI had not read a file the pull request replaces.",
        ),
        Unseen::ReadInEarlierAnswer => (
            "Not committed: Ask AI had read a file the commit replaces only in an earlier answer, and no longer had its text.",
            "Not opened: Ask AI had read a file the pull request replaces only in an earlier answer, and no longer had its text.",
        ),
        Unseen::ReadEarlierInThisAnswer => (
            "Not committed: Ask AI had read a file the commit replaces earlier in this answer, and no longer had its text.",
            "Not opened: Ask AI had read a file the pull request replaces earlier in this answer, and no longer had its text.",
        ),
        Unseen::PartNoLongerInHand { .. } => (
            "Not committed: Ask AI had read a file the commit replaces whole, and no longer had part of its text.",
            "Not opened: Ask AI had read a file the pull request replaces whole, and no longer had part of its text.",
        ),
        Unseen::ReadInPart { .. } => (
            "Not committed: Ask AI had read only part of a file the commit replaces whole.",
            "Not opened: Ask AI had read only part of a file the pull request replaces whole.",
        ),
        Unseen::NotChecked => (
            "Not committed: OneUptime could not check a file against what Ask AI read.",
            "Not opened: OneUptime could not check a file against what Ask AI read.",
        ),
    };
    match kind {
        ChangeKind::Commit => not_committed,
        ChangeKind::PullRequest => not_opened,
    }
}

/// A long path or branch by its end, cut between characters (`writeNameOnCard`).
fn name_on_card(name: &str) -> String {
    let length = name.chars().count();
    if length <= MAX_NAME_LENGTH {
        return name.to_string();
    }
    let end: String = name.chars().skip(length - (MAX_NAME_LENGTH - 1)).collect();
    format!("\u{2026}{end}")
}

/// The files of a line: the first few by name, the rest counted (`listFilesOnCard`).
fn files_on_card(findings: &[&Finding]) -> SentenceValue {
    let mut files: Vec<Sentence> = findings
        .iter()
        .take(MAX_FILES_NAMED)
        .map(|finding| {
            let name = text(name_on_card(&finding.file_path));
            Sentence::of("{{file}}", vec![("file", name)])
        })
        .collect();
    let rest = findings.len() - files.len();
    if rest > 0 {
        files.push(Sentence::counting(MORE_FILES, count_of(rest), Vec::new()));
    }
    list(files)
}

fn count_of(items: usize) -> i64 {
    i64::try_from(items).unwrap_or(i64::MAX)
}

/// The card's lines of what a change to `branch` would write over unseen: one for each kind,
/// what matters most first (`describeCodeFilesUnseenForPerson`).
pub(crate) fn card_lines(branch: &str, findings: &[Finding]) -> Vec<Sentence> {
    let mut by_kind: BTreeMap<usize, Vec<&Finding>> = BTreeMap::new();
    for finding in findings {
        let importance = finding.unseen.importance();
        by_kind.entry(importance).or_default().push(finding);
    }
    by_kind
        .into_values()
        .filter_map(|of_kind| {
            let template = card_line(&of_kind.first()?.unseen);
            let mut values = Vec::new();
            let mut read_on: Vec<&str> = Vec::new();
            for finding in &of_kind {
                if let Unseen::ReadOnAnotherBranch { read_on_branch } = &finding.unseen {
                    if !read_on.contains(&read_on_branch.as_str()) {
                        read_on.push(read_on_branch);
                    }
                }
            }
            match read_on[..] {
                [] => {}
                [one] => values.push(("readBranch", text(name_on_card(one)))),
                _ => values.push(("readBranch", term_in_sentence(ANOTHER_BRANCH))),
            }
            if template.other.contains("{{branch}}") {
                values.push(("branch", text(name_on_card(branch))));
            }
            values.push(("files", files_on_card(&of_kind)));
            Some(Sentence::counting(
                template,
                count_of(of_kind.len()),
                values,
            ))
        })
        .collect()
}

/// Why the change is not made where nobody is asked, by what matters most
/// (`summarizeCodeFilesUnseen`).
pub(crate) fn why_not_made(kind: ChangeKind, findings: &[Finding]) -> Option<&'static str> {
    findings
        .iter()
        .map(|finding| &finding.unseen)
        .min_by_key(|unseen| unseen.importance())
        .map(|unseen| not_made(kind, unseen))
}

/// The first line of what the model is told: that nothing was done, and why.
fn not_done(kind: ChangeKind, branch: &str, findings: &[Finding]) -> String {
    let every = |is_so: fn(&Unseen) -> bool| findings.iter().all(|one| is_so(&one.unseen));
    let is_none_in_hand = |unseen: &Unseen| {
        matches!(
            unseen,
            Unseen::ReadInEarlierAnswer | Unseen::ReadEarlierInThisAnswer
        )
    };
    let because = if every(|unseen| matches!(unseen, Unseen::ValuesHidden { .. })) {
        "your version of these files writes placeholders where values were hidden from you"
            .to_string()
    } else if every(|unseen| matches!(unseen, Unseen::ReadInEarlierAnswer)) {
        "you read these files in an earlier answer and no longer have their text".to_string()
    } else if every(|unseen| matches!(unseen, Unseen::ReadEarlierInThisAnswer)) {
        "you read these files earlier in this answer and their text has been left out of this conversation since".to_string()
    } else if every(is_none_in_hand) {
        "you read these files before and no longer have their text".to_string()
    } else if findings.iter().all(|finding| {
        is_none_in_hand(&finding.unseen)
            || matches!(finding.unseen, Unseen::PartNoLongerInHand { .. })
    }) {
        "you read these files before and no longer have all of their text".to_string()
    } else {
        let is_no_longer_had = findings
            .iter()
            .any(|finding| finding.unseen.is_no_longer_in_hand());
        let or_had = if is_no_longer_had {
            ", or no longer have"
        } else {
            ""
        };
        match kind {
            ChangeKind::Commit => format!(
                "writing these files whole would undo or replace what you have not read there{or_had}"
            ),
            ChangeKind::PullRequest => format!(
                "writing these files whole on top of {branch}, the branch it starts from, would undo or replace what you have not read there{or_had}"
            ),
        }
    };
    match kind {
        ChangeKind::Commit => {
            format!("Not done: nothing was committed to {branch}, because {because}:")
        }
        ChangeKind::PullRequest => {
            format!("Not done: no pull request was opened, because {because}:")
        }
    }
}

/// "once", "twice", "3 times" (`describeTimes`).
fn times(count: usize) -> String {
    match count {
        1 => "once".to_string(),
        2 => "twice".to_string(),
        count => format!("{count} times"),
    }
}

/// What a file's new version writes in place of hidden values, for the model
/// (`describeValuesHiddenForModel`).
fn values_hidden_line(
    branch: &str,
    file_path: &str,
    written: &[PlaceholderWritten],
    branch_text_not_read: bool,
) -> String {
    let places: Vec<String> = written
        .iter()
        .map(|one| {
            let lines = describe_line_ranges(&one.lines);
            match one.on_branch {
                0 => format!("{} on {lines}", one.placeholder),
                on_branch => format!(
                    "{} {}, on {lines}, where the file on {branch} has it {}",
                    one.placeholder,
                    times(one.written),
                    times(on_branch)
                ),
            }
        })
        .collect();
    let on_branch = if branch_text_not_read {
        format!("OneUptime could not read the file on {branch} to see whether it holds them itself")
    } else if written.iter().any(|one| one.on_branch > 0) {
        format!("the file on {branch} holds fewer of them")
    } else {
        format!("the file on {branch} does not hold them")
    };
    match places.is_empty() {
        true => format!(
            "- {file_path}: your version writes placeholders for values hidden from you, and {on_branch}."
        ),
        false => format!(
            "- {file_path}: your version writes {}. These are placeholders for values hidden from you, and {on_branch}.",
            places.join("; ")
        ),
    }
}

/// The line of one file in what the model is told.
fn file_line(branch: &str, finding: &Finding, now: &[(String, FileNow)]) -> String {
    let file = &finding.file_path;
    let no_longer = finding.unseen.no_longer_in_hand();
    let no_longer_have = || {
        format!(
            "{} earlier and no longer have {}",
            describe_line_ranges(no_longer),
            describe_lines_pronoun(no_longer)
        )
    };
    match &finding.unseen {
        Unseen::ValuesHidden {
            placeholders_written,
            branch_text_not_read,
        } => values_hidden_line(branch, file, placeholders_written, *branch_text_not_read),
        Unseen::ChangedSinceRead => {
            format!("- {file} changed on {branch} after you last read it there.")
        }
        Unseen::ReadOnAnotherBranch { read_on_branch } => format!(
            "- {file}: you read it on {read_on_branch}, and it is different on {branch}."
        ),
        Unseen::NotRead => format!("- {file} is on {branch}, and you have not read it."),
        Unseen::ReadInEarlierAnswer => format!(
            "- {file}: you read it in an earlier answer, and you no longer have its text."
        ),
        Unseen::ReadEarlierInThisAnswer => format!(
            "- {file}: you read it earlier in this answer, and its text has been left out of this conversation since, to keep it within your context window."
        ),
        Unseen::PartNoLongerInHand { line_count, .. } => format!(
            "- {file} has {} on {branch}, and you read {}.",
            describe_line_count(*line_count),
            no_longer_have()
        ),
        Unseen::ReadInPart {
            line_count,
            lines_not_read,
            ..
        } => {
            let and_no_longer = match no_longer.is_empty() {
                true => String::new(),
                false => format!("; you read {}", no_longer_have()),
            };
            format!(
                "- {file} has {} on {branch}, and you have not read {} of it{and_no_longer}.",
                describe_line_count(*line_count),
                describe_line_ranges(lines_not_read)
            )
        }
        Unseen::NotChecked => {
            let reason = now.iter().find_map(|(path, now)| match now {
                FileNow::Unreadable(reason) if path == file => Some(reason.as_str()),
                _ => None,
            });
            format!(
                "- {file} could not be checked on {branch}: {}",
                reason
                    .filter(|reason| !reason.is_empty())
                    .unwrap_or("the code host could not be read.")
            )
        }
    }
}

/// What the model is to do about each kind it was told of.
fn what_to_do(kind: ChangeKind, branch: &str, findings: &[Finding]) -> Vec<String> {
    let any = |is_so: fn(&Unseen) -> bool| findings.iter().any(|one| is_so(&one.unseen));
    let (a_change, propose_it) = match kind {
        ChangeKind::Commit => ("a commit", "propose the commit"),
        ChangeKind::PullRequest => ("a pull request", "propose the pull request"),
    };
    let read_there = format!("on {branch} with read_code_file and branchName \"{branch}\"");
    let read_lines =
        format!("on {branch} with read_code_file, branchName \"{branch}\", startLine and endLine");
    let mut said = Vec::new();
    if any(|unseen| {
        matches!(
            unseen,
            Unseen::ChangedSinceRead | Unseen::ReadOnAnotherBranch { .. } | Unseen::NotRead
        )
    }) {
        said.push(format!(
            "Read each of these files {read_there}, tell the user it changed since you read it or that you had not read it there, and write your change on each file as it is now."
        ));
    }
    if any(|unseen| matches!(unseen, Unseen::ReadInEarlierAnswer)) {
        said.push(format!(
            "Read each file you read in an earlier answer again in this answer, {read_there}, and only then write it whole: {a_change} replaces each file whole, and you no longer have the text you read before."
        ));
    }
    if any(|unseen| matches!(unseen, Unseen::ReadEarlierInThisAnswer)) {
        said.push(format!(
            "Read each file whose text was left out again now, {read_there}, and write it whole right after you read it: {a_change} replaces each file whole, and you no longer have the text you read before."
        ));
    }
    if any(|unseen| matches!(unseen, Unseen::ReadInPart { .. })) {
        said.push(format!(
            "Read the lines you have not read of each file you read only part of, {read_lines}, and only then write the whole file: {a_change} replaces each file whole, so a line you have not read would be dropped from it."
        ));
    }
    if any(|unseen| !unseen.no_longer_in_hand().is_empty()) {
        said.push(format!(
            "Read the lines you no longer have again now, {read_lines}, and write each file whole right after you read them: {a_change} replaces each file whole, and you no longer have the text you read of those lines before."
        ));
    }
    if any(|unseen| matches!(unseen, Unseen::NotChecked)) {
        said.push(format!(
            "A file that could not be checked may simply be unreachable for a moment: {propose_it} again; if it still cannot be checked, tell the user."
        ));
    }
    let mut hidden: Vec<String> = Vec::new();
    for finding in findings {
        let is_hidden = matches!(finding.unseen, Unseen::ValuesHidden { .. });
        if is_hidden && !hidden.contains(&finding.file_path) {
            hidden.push(finding.file_path.clone());
        }
    }
    if !hidden.is_empty() {
        said.push(format!(
            "OneUptime writes a hidden value back only on a line you keep exactly as read_code_file showed it, when no other line of the file reads the same with a different value - not on these lines. You cannot write those values yourself: they read as placeholders however often you read the file again. Keep each line with a placeholder exactly as you were shown it, and change only other lines; if such a line needs to change, or reads the same as another, leave the change to {} to a person - tell the user what to change, and where. Never write a placeholder, or a value you guess, in place of a hidden one. If the user asked you to write that placeholder text itself, tell them they can approve it with Ask to act.",
            english_list(&hidden)
        ));
    }
    said
}

/// What the model is told of a change that nobody is asked about and that is not made: what it
/// would have written over unseen, each file by its whole path, and what to do
/// (`describeCodeFilesUnseenForModel`). `now` holds why a file could not be read.
pub(crate) fn told_model(
    kind: ChangeKind,
    branch: &str,
    findings: &[Finding],
    now: &[(String, FileNow)],
) -> String {
    let mut lines = vec![not_done(kind, branch, findings)];
    lines.extend(
        findings
            .iter()
            .map(|finding| file_line(branch, finding, now)),
    );
    lines.extend(what_to_do(kind, branch, findings));
    lines.join("\n")
}

/// Why an approved change was not made: a file it writes changed on the branch after its card
/// was shown (`describeChangedSinceProposed`).
pub(crate) fn changed_since_shown(kind: ChangeKind, branch: &str, files: &[String]) -> String {
    let files = files.join(", ");
    let again = format!(
        "Read each of them again with read_code_file and branchName \"{branch}\", and propose the {} again on the files as they are now.",
        match kind {
            ChangeKind::Commit => "commit",
            ChangeKind::PullRequest => "pull request",
        }
    );
    match kind {
        ChangeKind::Commit => format!(
            "Nothing was committed: {files} changed on {branch} after this commit was shown for approval, or could not be read there again, so committing it now could undo a change nobody saw. {again}"
        ),
        ChangeKind::PullRequest => format!(
            "No pull request was opened: {files} changed on {branch} after this pull request was shown for approval, or could not be read there again, so it could undo a change nobody saw. {again}"
        ),
    }
}

/// Why a change whose card said nothing of hidden values was not made: they could not be
/// written back (`describeValuesNotWrittenBack`).
pub(crate) fn values_not_written_back(kind: ChangeKind, branch: &str, files: &[String]) -> String {
    let files = files.join(", ");
    let not_back = format!(
        "OneUptime could not write back the values hidden from you in {files} as the file on {branch} has them"
    );
    let again = format!(
        "Read each of them again with read_code_file and branchName \"{branch}\", keep each line with a placeholder exactly as you are shown it"
    );
    match kind {
        ChangeKind::Commit => format!(
            "Nothing was committed: {not_back}, so committing it would put placeholders where those values are. {again}, and propose the commit again."
        ),
        ChangeKind::PullRequest => format!(
            "No pull request was opened: {not_back}, so the pull request would put placeholders where those values are. {again}, and propose the pull request again."
        ),
    }
}

/// What a pull request approved anyway tells whoever reviews it: each file whose card had a
/// caution, in Markdown (`describeCodeFilesUnseenForReviewer`). None when it had none.
pub(crate) fn note_for_reviewer(base_branch: &str, findings: &[Finding]) -> Option<String> {
    if findings.is_empty() {
        return None;
    }
    let base = markdown_code_span(base_branch);
    let items: Vec<String> = findings
        .iter()
        .map(|finding| {
            let file = markdown_code_span(&finding.file_path);
            format!("- {file}: {}", said_to_reviewer(&base, &finding.unseen))
        })
        .collect();
    let is_no_longer_had = findings
        .iter()
        .any(|finding| finding.unseen.is_no_longer_in_hand());
    let or_had = if is_no_longer_had {
        ", or no longer had"
    } else {
        ""
    };
    Some(format!(
        "**Check these files' diffs.** Before this was approved, OneUptime said AI's versions of them may undo or replace what it did not read{or_had}:\n{}",
        items.join("\n")
    ))
}

/// What the note says of one file. `base` is written as Markdown.
fn said_to_reviewer(base: &str, unseen: &Unseen) -> String {
    let no_longer = unseen.no_longer_in_hand();
    match unseen {
        Unseen::ChangedSinceRead => format!("changed on {base} after AI read it."),
        Unseen::ReadOnAnotherBranch { read_on_branch } => format!(
            "AI read it on {}, and it is different on {base}.",
            markdown_code_span(read_on_branch)
        ),
        Unseen::NotRead => "AI did not read it before writing it.".to_string(),
        Unseen::ReadInEarlierAnswer => "AI read it in an earlier answer and no longer had its text when it wrote the whole file.".to_string(),
        Unseen::ReadEarlierInThisAnswer => "AI read it earlier in the same answer and no longer had its text when it wrote the whole file.".to_string(),
        Unseen::PartNoLongerInHand { line_count, .. } => format!(
            "AI read {} of its {} earlier and no longer had {} when it wrote the whole file.",
            describe_line_ranges(no_longer),
            describe_line_count(*line_count),
            describe_lines_pronoun(no_longer)
        ),
        Unseen::ReadInPart {
            line_count,
            lines_not_read,
            ..
        } => {
            let and_no_longer = match no_longer.is_empty() {
                true => String::new(),
                false => format!(
                    ", and it read {} earlier and no longer had {}",
                    describe_line_ranges(no_longer),
                    describe_lines_pronoun(no_longer)
                ),
            };
            format!(
                "AI did not read {} of its {} before writing the whole file{and_no_longer}.",
                describe_line_ranges(lines_not_read),
                describe_line_count(*line_count)
            )
        }
        Unseen::ValuesHidden {
            placeholders_written,
            ..
        } => {
            let places: Vec<String> = placeholders_written
                .iter()
                .map(|written| {
                    format!(
                        "{} on {}",
                        markdown_code_span(&written.placeholder),
                        describe_line_ranges(&written.lines)
                    )
                })
                .collect();
            match places.is_empty() {
                true => "AI's version writes placeholders for values hidden from AI, where the real values belong.".to_string(),
                false => format!(
                    "AI's version writes {}, placeholders for values hidden from AI, where the real values belong.",
                    places.join("; ")
                ),
            }
        }
        Unseen::NotChecked => {
            "OneUptime could not check it against what AI read.".to_string()
        }
    }
}

#[cfg(test)]
#[path = "words_tests.rs"]
mod tests;
