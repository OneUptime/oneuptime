//! What a commit says of a file, by how it was read: the cases of Node's `CodeFileSeen`,
//! `CodeFileLinesSeen`, `CodeFileReadInEarlierAnswer` and `CodeFileReadEarlierInThisAnswer`
//! tests, and every history of reads, pushes and answers against a plain account of it.

use std::collections::BTreeSet;

use serde_json::json;

use super::*;
use crate::ask_ai::records_seen::latest_records_seen;
use crate::code_changes::lines::lines_shown;

const REPOSITORY: Uuid = Uuid::from_u128(0xc0de_0000_0000_4000_8000_0000_0000_6313);
const PATH: &str = "src/a.ts";

/// The lines `first` to `last` of a file of 800.
fn part(first: usize, last: usize) -> Option<LinesShown> {
    lines_shown(800, first, last)
}

/// A file seen on a branch in this answer, its text in hand.
fn see(branch: &str, version: Option<&str>, lines: Option<LinesShown>) -> RecordSeen {
    let id = record_id(REPOSITORY, branch, PATH).unwrap_or_default();
    see_file(REPOSITORY, branch, PATH, version.map(str::to_string), lines).unwrap_or_else(|| {
        RecordSeen {
            record_type: RecordSeenType::CodeFile,
            record_id: id,
            revision: 0,
            parts: Vec::new(),
            is_partial: Some(true),
            lines_shown: None,
            from_earlier_answer: None,
            from_left_out_result: None,
        }
    })
}

/// Read whole.
fn read(branch: &str, version: &str) -> RecordSeen {
    see(branch, Some(version), None)
}

fn earlier(record: RecordSeen) -> RecordSeen {
    RecordSeen {
        from_earlier_answer: Some(true),
        ..record
    }
}

fn left_out(record: RecordSeen) -> RecordSeen {
    RecordSeen {
        from_left_out_result: Some(true),
        ..record
    }
}

/// What writing the file on `fix/login` would undo, which has it as `now`: the same whether the
/// conversation kept every record or only those a turn carries.
fn found(records: &[RecordSeen], now: &FileNow) -> Option<Unseen> {
    let all = find_unseen(records, REPOSITORY, "fix/login", PATH, now);
    let carried = latest_records_seen(records.to_vec());
    assert_eq!(
        find_unseen(&carried, REPOSITORY, "fix/login", PATH, now),
        all,
        "{records:?}"
    );
    all
}

/// The file at a version.
fn at(version: &str) -> FileNow {
    FileNow::File(version.to_string())
}

fn runs(of: &[(usize, usize)]) -> Vec<LineRange> {
    of.iter()
        .map(|&(first, last)| LineRange { first, last })
        .collect()
}

fn read_in_part(not_read: &[(usize, usize)], no_longer: &[(usize, usize)]) -> Option<Unseen> {
    Some(Unseen::ReadInPart {
        line_count: 800,
        lines_not_read: runs(not_read),
        lines_no_longer_in_hand: runs(no_longer),
    })
}

fn no_longer_in_hand(lines: &[(usize, usize)]) -> Option<Unseen> {
    Some(Unseen::PartNoLongerInHand {
        line_count: 800,
        lines_no_longer_in_hand: runs(lines),
    })
}

#[test]
fn a_file_is_kept_by_its_repository_branch_and_path() {
    let named = |branch: &str, path: &str| {
        see_file(REPOSITORY, branch, path, None, None).map(|record| record.record_id)
    };
    let id = |rest: &str| Some(format!("{REPOSITORY}:{rest}"));
    assert_eq!(named("fix/login", PATH), id("fix/login:src/a.ts"));
    assert_eq!(
        named(" refs/heads/fix/login ", " ///docs/a:b.md "),
        id("fix/login:docs/a:b.md")
    );
    assert_eq!(named("main", "./src//a.ts"), id("main:./src//a.ts"));
    assert_eq!(named("refs/tags/v1", "a"), id("refs/tags/v1:a"));
    for (branch, path) in [("", "a"), ("a:b", "a"), ("main", ""), ("main", "/")] {
        assert_eq!(named(branch, path), None, "{branch:?} {path:?}");
    }
    let room = MAX_RECORD_ID_LENGTH - format!("{REPOSITORY}:main:").len();
    assert!(named("main", &"a".repeat(room)).is_some());
    assert_eq!(named("main", &"a".repeat(room + 1)), None);
}

#[test]
fn a_record_is_the_version_shown_and_the_lines_of_it() {
    let whole = serde_json::to_value(read("main", "f1")).unwrap_or_default();
    assert_eq!(
        whole,
        json!({
            "recordType": "CodeFile",
            "recordId": format!("{REPOSITORY}:main:src/a.ts"),
            "revision": 0,
            "parts": [{ "id": "version", "fingerprint": "f1" }]
        })
    );
    let some = serde_json::to_value(see("main", Some("f1"), part(340, 460))).unwrap_or_default();
    assert_eq!(
        some["linesShown"],
        json!({ "lineCount": 800, "ranges": [{ "first": 340, "last": 460 }] })
    );
    // A file that was not there has no version and no lines.
    let none = see("main", None, part(1, 2));
    assert_eq!((none.parts, none.lines_shown), (Vec::new(), None));
}

#[test]
fn a_version_is_told_by_its_git_blob_and_the_installations_own_key() {
    // As `git hash-object` names these files.
    assert_eq!(
        git_blob_sha("hello\n", None),
        "ce013625030ba8dba906f756967f9e9ca394464a"
    );
    assert_eq!(
        git_blob_sha("", Some("4b825dc642cb6eb9a060e54bf8d69288fbee4904")),
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"
    );
    assert_eq!(
        git_blob_sha("", Some(&"a".repeat(64))),
        "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813"
    );
    let ours = VersionFingerprints::new("one signing key");
    let blob = "ce013625030ba8dba906f756967f9e9ca394464a";
    assert_eq!(ours.of_blob(blob).len(), 16);
    assert_eq!(
        ours.of_blob(blob),
        ours.of_blob(&format!(" {} ", blob.to_uppercase()))
    );
    assert_ne!(
        ours.of_blob(blob),
        VersionFingerprints::new("another signing key").of_blob(blob)
    );
    assert!(!blob.starts_with(&ours.of_blob(blob)));
}

#[test]
fn the_last_view_on_the_branch_decides() {
    assert_eq!(found(&[read("fix/login", "a")], &at("a")), None);
    assert_eq!(
        found(&[read("fix/login", "a")], &at("b")),
        Some(Unseen::ChangedSinceRead)
    );
    // Deleted or renamed since: writing it would put it back.
    assert_eq!(
        found(&[read("fix/login", "a")], &FileNow::Absent),
        Some(Unseen::ChangedSinceRead)
    );
    let not_there = [see("fix/login", None, None)];
    assert_eq!(found(&not_there, &FileNow::Absent), None);
    assert_eq!(found(&not_there, &at("a")), Some(Unseen::ChangedSinceRead));
    // An older view that matches does not hide a later one, on this branch or on another.
    assert_eq!(
        found(&[read("fix/login", "a"), read("fix/login", "b")], &at("a")),
        Some(Unseen::ChangedSinceRead)
    );
    assert_eq!(
        found(&[read("fix/login", "a"), read("main", "b")], &at("b")),
        Some(Unseen::ChangedSinceRead)
    );
}

#[test]
fn a_file_never_read_on_the_branch_is_held_to_what_was_read_elsewhere() {
    assert_eq!(found(&[read("main", "a")], &at("a")), None);
    let on = |branch: &str| {
        Some(Unseen::ReadOnAnotherBranch {
            read_on_branch: branch.to_string(),
        })
    };
    assert_eq!(found(&[read("main", "a")], &at("b")), on("main"));
    let several = [read("main", "a"), read("release", "b"), read("main", "a")];
    assert_eq!(found(&several, &at("b")), None);
    assert_eq!(found(&several, &at("c")), on("main"));
    // A new file, whatever was read of it elsewhere.
    assert_eq!(found(&[read("main", "a")], &FileNow::Absent), None);
    assert_eq!(found(&[], &FileNow::Absent), None);
    assert_eq!(found(&[], &at("a")), Some(Unseen::NotRead));
    assert_eq!(
        found(&[see("main", None, None)], &at("a")),
        Some(Unseen::NotRead)
    );
    // A branch whose name differs only in case is another branch.
    assert_eq!(found(&[read("Fix/login", "a")], &at("b")), on("Fix/login"));
}

#[test]
fn another_file_another_repository_and_a_branch_that_cannot_be_read_say_nothing_of_this_one() {
    let other_name = see_file(REPOSITORY, "fix/login", "src/A.ts", Some("a".into()), None);
    let other_repository = see_file(
        Uuid::from_u128(7),
        "fix/login",
        PATH,
        Some("a".into()),
        None,
    );
    let mut of_a_workflow = read("fix/login", "a");
    of_a_workflow.record_type = RecordSeenType::Workflow;
    let mut in_part = read("fix/login", "a");
    in_part.is_partial = Some(true);
    let mut unnamed = read("fix/login", "a");
    unnamed.record_id = format!("{REPOSITORY}:fix/login");
    let records: Vec<RecordSeen> = other_name
        .into_iter()
        .chain(other_repository)
        .chain([of_a_workflow, in_part, unnamed])
        .collect();
    assert_eq!(found(&records, &at("a")), Some(Unseen::NotRead));

    let mut upper = read("fix/login", "a");
    upper.record_id = upper.record_id.replace(
        &REPOSITORY.to_string(),
        &REPOSITORY.to_string().to_uppercase(),
    );
    assert_eq!(
        find_unseen(&[upper], REPOSITORY, "fix/login", PATH, &at("a")),
        None
    );
    for records in [vec![], vec![read("fix/login", "a")]] {
        assert_eq!(
            found(&records, &FileNow::Unreadable("It took too long.".into())),
            Some(Unseen::NotChecked)
        );
    }
}

#[test]
fn a_file_read_in_part_names_the_lines_never_read() {
    let window = |first, last| see("fix/login", Some("a"), part(first, last));
    assert_eq!(
        found(&[window(340, 460)], &at("a")),
        read_in_part(&[(1, 339), (461, 800)], &[])
    );
    assert_eq!(found(&[window(1, 400), window(401, 800)], &at("a")), None);
    assert_eq!(
        found(
            &[window(100, 220), window(300, 420), window(200, 320)],
            &at("a")
        ),
        read_in_part(&[(1, 99), (421, 800)], &[])
    );
    // The whole file before or after a window, or written by a commit of its own.
    for whole_first in [true, false] {
        let mut records = vec![window(1, 9), read("fix/login", "a")];
        if whole_first {
            records.reverse();
        }
        assert_eq!(found(&records, &at("a")), None);
    }
    // Read in part on main, where it is the same: one version is the same lines everywhere.
    let on_main = see("main", Some("a"), part(1, 400));
    assert_eq!(
        found(std::slice::from_ref(&on_main), &at("a")),
        read_in_part(&[(401, 800)], &[])
    );
    assert_eq!(found(&[on_main.clone(), window(401, 800)], &at("a")), None);
    // Another version adds nothing, nor does this one read before another was seen there.
    let of_another = see("main", Some("b"), part(401, 800));
    assert_eq!(
        found(&[of_another, window(1, 400)], &at("a")),
        read_in_part(&[(401, 800)], &[])
    );
    assert_eq!(
        found(
            &[window(1, 400), read("fix/login", "b"), window(401, 800)],
            &at("a")
        ),
        read_in_part(&[(1, 400)], &[])
    );
    // A read that showed no line whole.
    assert_eq!(
        found(&[window(1, 0)], &at("a")),
        read_in_part(&[(1, 800)], &[])
    );
    assert_eq!(
        found(&[window(340, 460)], &at("b")),
        Some(Unseen::ChangedSinceRead)
    );
    assert_eq!(
        found(&[window(340, 460)], &FileNow::Unreadable(String::new())),
        Some(Unseen::NotChecked)
    );
}

#[test]
fn a_file_read_in_an_earlier_answer_is_no_longer_in_hand() {
    let before = Some(Unseen::ReadInEarlierAnswer);
    let window = |first, last| see("fix/login", Some("a"), part(first, last));
    let whole = || earlier(read("fix/login", "a"));
    assert_eq!(found(&[whole()], &at("a")), before);
    assert_eq!(found(&[whole(), read("fix/login", "a")], &at("a")), None);
    assert_eq!(found(&[whole(), read("main", "a")], &at("a")), None);
    assert_eq!(found(&[earlier(read("main", "a"))], &at("a")), before);
    // All of it was read: what is not in hand is never said as not read.
    assert_eq!(
        found(&[whole(), window(1, 400)], &at("a")),
        no_longer_in_hand(&[(401, 800)])
    );
    assert_eq!(
        found(&[earlier(window(1, 400)), window(401, 800)], &at("a")),
        no_longer_in_hand(&[(1, 400)])
    );
    assert_eq!(
        found(&[earlier(window(1, 200)), window(401, 800)], &at("a")),
        read_in_part(&[(201, 400)], &[(1, 200)])
    );
    assert_eq!(
        found(
            &[earlier(window(1, 400)), earlier(window(401, 800))],
            &at("a")
        ),
        before
    );
    assert_eq!(found(&[earlier(window(1, 400))], &at("a")), before);
    // A change since, or another branch, is said as that.
    assert_eq!(found(&[whole()], &at("b")), Some(Unseen::ChangedSinceRead));
    assert_eq!(
        found(&[earlier(read("main", "a"))], &at("b")),
        Some(Unseen::ReadOnAnotherBranch {
            read_on_branch: "main".to_string()
        })
    );
    assert_eq!(found(&[earlier(read("main", "a"))], &FileNow::Absent), None);
}

#[test]
fn a_file_whose_text_was_left_out_of_this_answer_is_no_longer_in_hand() {
    let earlier_here = Some(Unseen::ReadEarlierInThisAnswer);
    let window = |first, last| see("fix/login", Some("a"), part(first, last));
    let whole = || left_out(read("fix/login", "a"));
    assert_eq!(found(&[whole()], &at("a")), earlier_here);
    assert_eq!(found(&[whole(), read("fix/login", "a")], &at("a")), None);
    assert_eq!(found(&[whole(), read("main", "a")], &at("a")), None);
    assert_eq!(
        found(&[whole(), window(1, 400)], &at("a")),
        no_longer_in_hand(&[(401, 800)])
    );
    assert_eq!(
        found(&[left_out(window(1, 400)), window(401, 800)], &at("a")),
        no_longer_in_hand(&[(1, 400)])
    );
    let on_main = left_out(see("main", Some("a"), part(1, 400)));
    assert_eq!(
        found(&[on_main, window(401, 800)], &at("a")),
        no_longer_in_hand(&[(1, 400)])
    );
    assert_eq!(
        found(&[left_out(window(1, 200)), window(401, 800)], &at("a")),
        read_in_part(&[(201, 400)], &[(1, 200)])
    );
    assert_eq!(
        found(
            &[left_out(window(1, 400)), window(401, 800), window(1, 400)],
            &at("a")
        ),
        None
    );
    assert_eq!(
        found(
            &[left_out(window(1, 400)), left_out(window(401, 800))],
            &at("a")
        ),
        earlier_here
    );
    // A short read in hand, and a longer one of the same version left out after it.
    assert_eq!(
        found(&[window(1, 100), whole()], &at("a")),
        no_longer_in_hand(&[(101, 800)])
    );
    assert_eq!(found(&[read("fix/login", "a"), whole()], &at("a")), None);
    // In hand is a version that the model saw change since.
    let changed_and_back = [
        read("fix/login", "a"),
        left_out(read("fix/login", "b")),
        left_out(read("fix/login", "a")),
    ];
    assert_eq!(found(&changed_and_back, &at("a")), earlier_here);
    // Read in both answers: the nearer is said.
    assert_eq!(
        found(&[earlier(read("fix/login", "a")), whole()], &at("a")),
        earlier_here
    );
    assert_eq!(
        found(&[left_out(earlier(read("fix/login", "a")))], &at("a")),
        Some(Unseen::ReadInEarlierAnswer)
    );
    assert_eq!(
        found(&[left_out(read("main", "a"))], &at("a")),
        earlier_here
    );
    assert_eq!(found(&[whole()], &at("b")), Some(Unseen::ChangedSinceRead));
}

/// A sequence of numbers that is the same on every run.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap_or(0) % end
    }
}

const BRANCHES: [&str; 3] = ["fix/login", "main", "release"];
const VERSIONS: [&str; 3] = ["a", "b", "c"];
const LINES: usize = 12;

/// The same as [`find_unseen`], from the sets of lines each read showed.
fn plain_account(records: &[RecordSeen], now: Option<&str>) -> Option<Unseen> {
    let version = |record: &RecordSeen| {
        let part = record.parts.first();
        part.and_then(|part| part.fingerprint.clone())
    };
    let on = |branch: &str| -> Vec<&RecordSeen> {
        let id = record_id(REPOSITORY, branch, PATH).unwrap_or_default();
        records
            .iter()
            .filter(|record| record.record_id == id)
            .collect()
    };
    let here = on(BRANCHES[0]);
    if here
        .last()
        .is_some_and(|last| version(last).as_deref() != now)
    {
        return Some(Unseen::ChangedSinceRead);
    }
    let now = now?;
    // On each branch, what was read there since another version was last seen there.
    let current: Vec<&RecordSeen> = BRANCHES
        .iter()
        .flat_map(|branch| {
            let seen = on(branch);
            let since = seen
                .iter()
                .rposition(|record| version(record).as_deref() != Some(now))
                .map_or(0, |at| at + 1);
            seen[since..].to_vec()
        })
        .collect();
    if current.is_empty() {
        let last = records.iter().rev().find(|record| {
            // The last view of its branch, and of a file.
            let id = &record.record_id;
            let is_last = records
                .iter()
                .rev()
                .find(|other| other.record_id == *id)
                .is_some_and(|other| std::ptr::eq(other, *record));
            is_last && version(record).is_some()
        });
        return Some(last.map_or(Unseen::NotRead, |record| {
            let branch = record.record_id.split(':').nth(1).unwrap_or_default();
            Unseen::ReadOnAnotherBranch {
                read_on_branch: branch.to_string(),
            }
        }));
    }
    let lines = |of: &[&RecordSeen]| -> BTreeSet<usize> {
        of.iter()
            .flat_map(|record| match &record.lines_shown {
                None => (1..=LINES).collect::<Vec<_>>(),
                Some(shown) => shown
                    .ranges
                    .iter()
                    .flat_map(|run| run.first..=run.last)
                    .collect(),
            })
            .collect()
    };
    let is_earlier = |record: &&&RecordSeen| record.from_earlier_answer == Some(true);
    let in_hand: Vec<&RecordSeen> = current
        .iter()
        .filter(|record| !is_earlier(record) && record.from_left_out_result != Some(true))
        .copied()
        .collect();
    if in_hand.is_empty() {
        let is_of_this_answer = current.iter().any(|record| !is_earlier(&record));
        return Some(match is_of_this_answer {
            true => Unseen::ReadEarlierInThisAnswer,
            false => Unseen::ReadInEarlierAnswer,
        });
    }
    let (held, ever) = (lines(&in_hand), lines(&current));
    let runs_of = |is_in: &dyn Fn(&usize) -> bool| {
        crate::code_changes::lines::joined((1..=LINES).filter(|line| is_in(line)).map(|line| {
            LineRange {
                first: line,
                last: line,
            }
        }))
    };
    let lines_not_read = runs_of(&|line| !ever.contains(line));
    let lines_no_longer_in_hand = runs_of(&|line| ever.contains(line) && !held.contains(line));
    match (
        lines_not_read.is_empty(),
        lines_no_longer_in_hand.is_empty(),
    ) {
        (true, true) => None,
        (true, false) => Some(Unseen::PartNoLongerInHand {
            line_count: LINES,
            lines_no_longer_in_hand,
        }),
        (false, _) => Some(Unseen::ReadInPart {
            line_count: LINES,
            lines_not_read,
            lines_no_longer_in_hand,
        }),
    }
}

#[test]
fn every_history_of_reads_pushes_and_answers_agrees_with_a_plain_account_of_it() {
    let mut numbers = Numbers(18_128);
    let mut kinds = BTreeSet::new();
    for _ in 0..6_000 {
        let answers = 1 + numbers.below(3);
        let mut records: Vec<RecordSeen> = Vec::new();
        for _ in 0..answers {
            for record in &mut records {
                record.from_earlier_answer = Some(true);
            }
            for _ in 0..numbers.below(5) {
                let branch = BRANCHES[numbers.below(BRANCHES.len())];
                let version = VERSIONS.get(numbers.below(VERSIONS.len() + 1)).copied();
                let first = 1 + numbers.below(LINES);
                let last = first + numbers.below(LINES);
                let shown = match numbers.below(3) {
                    0 => None,
                    _ => lines_shown(LINES, first, last.min(LINES)),
                };
                let record = see(branch, version, shown);
                records.push(match numbers.below(3) {
                    0 => left_out(record),
                    _ => record,
                });
            }
        }
        let now = VERSIONS.get(numbers.below(VERSIONS.len() + 1)).copied();
        let read = now.map_or(FileNow::Absent, at);
        let said = found(&records, &read);
        assert_eq!(said, plain_account(&records, now), "{records:?} {now:?}");
        kinds.insert(said.map_or(99, |unseen| unseen.importance()));
    }
    // Each of the kinds was met, but for the two that no record decides.
    assert_eq!(kinds, BTreeSet::from([1, 2, 3, 4, 5, 6, 7, 99]));
}

#[test]
fn a_finding_is_kept_as_the_cards_arguments_carry_it() {
    let finding = Finding {
        file_path: PATH.to_string(),
        unseen: Unseen::ReadInPart {
            line_count: 800,
            lines_not_read: runs(&[(1, 9)]),
            lines_no_longer_in_hand: Vec::new(),
        },
    };
    let kept = serde_json::to_value(&finding).unwrap_or_default();
    assert_eq!(
        kept,
        json!({
            "filePath": PATH,
            "unseen": "ReadInPart",
            "lineCount": 800,
            "linesNotRead": [{ "first": 1, "last": 9 }]
        })
    );
    assert_eq!(serde_json::from_value::<Finding>(kept).ok(), Some(finding));
    let hidden = json!({
        "filePath": PATH,
        "unseen": "ValuesHidden",
        "placeholdersWritten": [{
            "placeholder": "[redacted-ip]", "written": 2, "onBranch": 1,
            "lines": [{ "first": 3, "last": 3 }]
        }]
    });
    let read = serde_json::from_value::<Finding>(hidden.clone());
    assert!(read.is_ok(), "{read:?}");
    let written_again = read.ok().and_then(|read| serde_json::to_value(read).ok());
    assert_eq!(written_again, Some(hidden));
    for plain in ["NotRead", "ChangedSinceRead", "NotChecked"] {
        let kept = json!({ "filePath": PATH, "unseen": plain });
        let read = serde_json::from_value::<Finding>(kept.clone()).ok();
        assert_eq!(
            read.and_then(|read| serde_json::to_value(read).ok()),
            Some(kept)
        );
    }
}
