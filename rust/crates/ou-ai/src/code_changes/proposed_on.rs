//! What a change of code was proposed on, kept with its arguments (Node's
//! `CodeChangeProposedOn`): the version of each file its card was shown on, and what the card
//! said of them. An approved change is made on those versions, or not at all.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::seen::{FileNow, Finding, Unseen};
use crate::ask_ai::records_seen::LineRange;

/// The argument it is kept in, which the Dashboard does not show. OneUptime writes it over
/// whatever the model sent there (`CODE_CHANGE_PROPOSED_ON_KEY`).
pub(super) const PROPOSED_ON_KEY: &str = "filesProposedOn";
/// The most runs of lines of one file it keeps (`MAX_LINE_RANGES`).
const MAX_LINE_RANGES: usize = 1000;

/// A file as the card was shown on it (`CodeFileProposedOn`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FileProposedOn {
    file_path: String,
    /// The fingerprint of its version; none where the branch had no such file.
    fingerprint: Option<String>,
}

/// What a change was proposed on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProposedOn {
    /// The branch the files were read on: the one committed to, or a pull request's base.
    pub(super) branch_name: String,
    /// Each file that could be read there.
    files: Vec<FileProposedOn>,
    /// What the card said the change writes over.
    pub(super) unseen: Vec<Finding>,
}

/// What the arguments of an approved change say it was proposed on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Proposal {
    /// Nothing: no card compared its files.
    None,
    /// Something that says nothing to this server.
    Unreadable,
    /// This.
    On(ProposedOn),
}

impl Proposal {
    /// Out of a change's arguments (`readCodeChangeProposedOn`).
    pub(super) fn read(args: &Map<String, Value>) -> Self {
        let Some(kept) = args.get(PROPOSED_ON_KEY).filter(|kept| !kept.is_null()) else {
            return Self::None;
        };
        ProposedOn::deserialize(kept).map_or(Self::Unreadable, Self::On)
    }
}

impl ProposedOn {
    /// The card shown on `files` as `branch_name` has them now, which said `unseen` of them
    /// (`getCodeChangeProposedOn`).
    pub(super) fn new(branch_name: &str, files: &[(String, FileNow)], unseen: &[Finding]) -> Self {
        let mut unseen = unseen.to_vec();
        for finding in &mut unseen {
            cut_runs(&mut finding.unseen);
        }
        Self {
            branch_name: branch_name.to_string(),
            files: files
                .iter()
                .filter_map(|(file_path, now)| {
                    Some(FileProposedOn {
                        file_path: file_path.clone(),
                        fingerprint: match now {
                            FileNow::File(fingerprint) => Some(fingerprint.clone()),
                            FileNow::Absent => None,
                            // The card said it could not be checked.
                            FileNow::Unreadable(_) => return None,
                        },
                    })
                })
                .collect(),
            unseen,
        }
    }

    /// Into a change's arguments.
    pub(super) fn keep_in(&self, args: &mut Map<String, Value>) {
        if let Ok(kept) = serde_json::to_value(self) {
            args.insert(PROPOSED_ON_KEY.to_string(), kept);
        }
    }

    /// The files the card compared that are no longer as it showed them, or can no longer be
    /// read, in `now`'s order (`findCodeFilesChangedSinceProposed`).
    pub(super) fn changed_since(&self, now: &[(String, FileNow)]) -> Vec<String> {
        now.iter()
            .filter(|(file_path, now)| {
                let shown = self.files.iter().find(|file| file.file_path == *file_path);
                shown.is_some_and(|shown| match now {
                    FileNow::File(fingerprint) => shown.fingerprint.as_ref() != Some(fingerprint),
                    FileNow::Absent => shown.fingerprint.is_some(),
                    FileNow::Unreadable(_) => true,
                })
            })
            .map(|(file_path, _)| file_path.clone())
            .collect()
    }

    /// Whether the card said that the change writes placeholders into this file.
    pub(super) fn said_values_hidden(&self, file_path: &str) -> bool {
        self.unseen.iter().any(|finding| {
            finding.file_path == file_path && matches!(finding.unseen, Unseen::ValuesHidden { .. })
        })
    }
}

/// Only so many runs of lines are kept with an action.
fn cut_runs(unseen: &mut Unseen) {
    let cut = |runs: &mut Vec<LineRange>| runs.truncate(MAX_LINE_RANGES);
    match unseen {
        Unseen::ValuesHidden {
            placeholders_written,
            ..
        } => placeholders_written
            .iter_mut()
            .for_each(|written| cut(&mut written.lines)),
        Unseen::PartNoLongerInHand {
            lines_no_longer_in_hand,
            ..
        } => cut(lines_no_longer_in_hand),
        Unseen::ReadInPart {
            lines_not_read,
            lines_no_longer_in_hand,
            ..
        } => {
            cut(lines_not_read);
            cut(lines_no_longer_in_hand);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::code_changes::values::PlaceholderWritten;

    fn file(path: &str, now: FileNow) -> (String, FileNow) {
        (path.to_string(), now)
    }

    fn version(of: &str) -> FileNow {
        FileNow::File(of.to_string())
    }

    fn unreadable() -> FileNow {
        FileNow::Unreadable("GitHub answered 502 for it.".to_string())
    }

    fn run(first: usize, last: usize) -> LineRange {
        LineRange { first, last }
    }

    /// As the last release with the Node server kept it: a card that waited over the upgrade is
    /// approved here.
    fn kept_by_node() -> Value {
        json!({
            "branchName": "fix/login",
            "files": [
                { "filePath": "src/a.ts", "fingerprint": "0123456789abcdef" },
                { "filePath": "src/new.ts", "fingerprint": null }
            ],
            "unseen": [
                { "filePath": "src/a.ts", "unseen": "ValuesHidden", "placeholdersWritten": [
                    { "placeholder": "[redacted-ip]", "written": 2, "onBranch": 1, "lines": [{ "first": 3, "last": 4 }] }
                ] },
                { "filePath": "src/a.ts", "unseen": "ReadInPart", "lineCount": 900,
                  "linesNotRead": [{ "first": 401, "last": 900 }] },
                { "filePath": "src/b.ts", "unseen": "ReadOnAnotherBranch", "readOnBranch": "main" },
                { "filePath": "src/c.ts", "unseen": "NotChecked" }
            ]
        })
    }

    fn read_back() -> ProposedOn {
        ProposedOn {
            branch_name: "fix/login".to_string(),
            files: vec![
                FileProposedOn {
                    file_path: "src/a.ts".to_string(),
                    fingerprint: Some("0123456789abcdef".to_string()),
                },
                FileProposedOn {
                    file_path: "src/new.ts".to_string(),
                    fingerprint: None,
                },
            ],
            unseen: [
                (
                    "src/a.ts",
                    Unseen::ValuesHidden {
                        placeholders_written: vec![PlaceholderWritten {
                            placeholder: "[redacted-ip]".to_string(),
                            written: 2,
                            on_branch: 1,
                            lines: vec![run(3, 4)],
                        }],
                        branch_text_not_read: false,
                    },
                ),
                (
                    "src/a.ts",
                    Unseen::ReadInPart {
                        line_count: 900,
                        lines_not_read: vec![run(401, 900)],
                        lines_no_longer_in_hand: Vec::new(),
                    },
                ),
                (
                    "src/b.ts",
                    Unseen::ReadOnAnotherBranch {
                        read_on_branch: "main".to_string(),
                    },
                ),
                ("src/c.ts", Unseen::NotChecked),
            ]
            .map(|(path, unseen)| Finding {
                file_path: path.to_string(),
                unseen,
            })
            .to_vec(),
        }
    }

    #[test]
    fn it_is_kept_as_the_dashboard_and_the_node_server_know_it() {
        let mut args = Map::from_iter([(PROPOSED_ON_KEY.to_string(), kept_by_node())]);
        assert_eq!(Proposal::read(&args), Proposal::On(read_back()));
        args.insert(PROPOSED_ON_KEY.to_string(), json!("what the model sent"));
        assert_eq!(Proposal::read(&args), Proposal::Unreadable);
        read_back().keep_in(&mut args);
        assert_eq!(args.get(PROPOSED_ON_KEY), Some(&kept_by_node()));
        assert_eq!(Proposal::read(&Map::new()), Proposal::None);
    }

    #[test]
    fn it_holds_each_file_that_was_read_and_only_so_many_runs_of_lines() {
        let many: Vec<LineRange> = (0..1500).map(|n| run(n * 2 + 1, n * 2 + 1)).collect();
        let on = ProposedOn::new(
            "main",
            &[
                file("a.ts", version("one")),
                file("new.ts", FileNow::Absent),
                file("c.ts", unreadable()),
            ],
            &[Finding {
                file_path: "a.ts".to_string(),
                unseen: Unseen::ReadInPart {
                    line_count: 4000,
                    lines_not_read: many,
                    lines_no_longer_in_hand: Vec::new(),
                },
            }],
        );
        let paths: Vec<&str> = on
            .files
            .iter()
            .map(|file| file.file_path.as_str())
            .collect();
        assert_eq!(paths, vec!["a.ts", "new.ts"]);
        let Unseen::ReadInPart { lines_not_read, .. } = &on.unseen[0].unseen else {
            unreachable!("it says what it was given");
        };
        assert_eq!(lines_not_read.len(), MAX_LINE_RANGES);
    }

    #[test]
    fn a_file_that_is_another_version_or_not_there_or_unreadable_changed_since() {
        let on = ProposedOn::new(
            "main",
            &[
                file("same.ts", version("one")),
                file("pushed.ts", version("one")),
                file("deleted.ts", version("one")),
                file("gone.ts", version("one")),
                file("new.ts", FileNow::Absent),
                file("added.ts", FileNow::Absent),
                file("unknown.ts", unreadable()),
            ],
            &[],
        );
        let now = [
            file("same.ts", version("one")),
            file("pushed.ts", version("two")),
            file("deleted.ts", FileNow::Absent),
            file("gone.ts", unreadable()),
            file("new.ts", FileNow::Absent),
            file("added.ts", version("theirs")),
            // The card said it could not be checked, so whoever approved it knew.
            file("unknown.ts", version("any")),
        ];
        assert_eq!(
            on.changed_since(&now),
            vec!["pushed.ts", "deleted.ts", "gone.ts", "added.ts"]
        );
    }

    #[test]
    fn it_knows_of_which_files_the_card_said_that_placeholders_are_written() {
        let on = read_back();
        assert!(on.said_values_hidden("src/a.ts"));
        assert!(!on.said_values_hidden("src/b.ts"));
    }
}
