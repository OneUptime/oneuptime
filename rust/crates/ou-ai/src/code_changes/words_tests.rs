//! What the card, the model and a pull request's reviewer are told of a change: the cases of
//! Node's `CodeFilesSeen` and `AIActionWordsCode*` tests.

use serde_json::json;

use super::*;
use crate::ask_ai::records_seen::LineRange;
use crate::setup_actions::words::english_lines;

/// The Dashboard's own list of the sentences a card may say, which its languages word.
const DASHBOARD_WORDS: &str =
    include_str!("../../../../../packages/Common/Types/AI/AIActionWords.ts");

fn of(file_path: &str, unseen: Unseen) -> Finding {
    Finding {
        file_path: file_path.to_string(),
        unseen,
    }
}

fn read_on(branch: &str) -> Unseen {
    Unseen::ReadOnAnotherBranch {
        read_on_branch: branch.to_string(),
    }
}

fn run(first: usize, last: usize) -> LineRange {
    LineRange { first, last }
}

fn in_part(not_read: Vec<LineRange>, no_longer: Vec<LineRange>) -> Unseen {
    Unseen::ReadInPart {
        line_count: 2000,
        lines_not_read: not_read,
        lines_no_longer_in_hand: no_longer,
    }
}

fn no_longer(lines: Vec<LineRange>) -> Unseen {
    Unseen::PartNoLongerInHand {
        line_count: 2000,
        lines_no_longer_in_hand: lines,
    }
}

fn hidden(written: &[(&str, usize, usize, LineRange)]) -> Unseen {
    Unseen::ValuesHidden {
        placeholders_written: written
            .iter()
            .map(
                |(placeholder, written, on_branch, line)| PlaceholderWritten {
                    placeholder: (*placeholder).to_string(),
                    written: *written,
                    on_branch: *on_branch,
                    lines: vec![*line],
                },
            )
            .collect(),
        branch_text_not_read: false,
    }
}

fn every_kind() -> Vec<Unseen> {
    vec![
        Unseen::NotChecked,
        in_part(vec![run(1, 339)], Vec::new()),
        no_longer(vec![run(1, 9)]),
        Unseen::ReadEarlierInThisAnswer,
        Unseen::ReadInEarlierAnswer,
        Unseen::NotRead,
        read_on("main"),
        Unseen::ChangedSinceRead,
        hidden(&[("[redacted-ip]", 1, 0, run(3, 3))]),
    ]
}

fn on_card(branch: &str, findings: &[Finding]) -> Vec<String> {
    card_lines(branch, findings)
        .iter()
        .map(Sentence::english)
        .collect()
}

#[test]
fn the_dashboard_has_each_sentence_word_for_word() {
    let knows = |template: &str| {
        let written = serde_json::to_string(template).unwrap_or_default();
        assert!(DASHBOARD_WORDS.contains(&written), "{template}");
    };
    for unseen in every_kind() {
        let line = card_line(&unseen);
        knows(line.one);
        knows(line.other);
        knows(not_made(ChangeKind::Commit, &unseen));
        knows(not_made(ChangeKind::PullRequest, &unseen));
    }
    knows(MORE_FILES.one);
    knows(MORE_FILES.other);
    knows(ANOTHER_BRANCH);
}

#[test]
fn the_card_has_one_line_for_each_kind_what_matters_most_first() {
    let findings: Vec<Finding> = every_kind()
        .into_iter()
        .zip(["i", "h", "g", "f", "e", "d", "c", "b", "a"])
        .map(|(unseen, name)| of(&format!("src/{name}.ts"), unseen))
        .collect();
    assert_eq!(
        on_card("fix/login", &findings),
        vec![
            "Values that look like secrets or personal data were hidden from Ask AI, and its version of this file writes placeholders in their place: src/a.ts.",
            "This file changed on fix/login after Ask AI read it, and Ask AI's version undoes that change: src/b.ts.",
            "Ask AI read this file on main, but it is different on fix/login, so Ask AI's version may undo changes made there: src/c.ts.",
            "Ask AI wrote this file without reading it, and it replaces the one on fix/login: src/d.ts.",
            "Ask AI read this file in an earlier answer and no longer has its text, and its version replaces all of it: src/e.ts.",
            "Ask AI read this file earlier in this answer and no longer has its text, and its version replaces all of it: src/f.ts.",
            "Ask AI read this file and no longer has part of its text, and its version replaces all of it: src/g.ts.",
            "Ask AI read only part of this file, and its version replaces all of it: src/h.ts.",
            "OneUptime could not check this file on fix/login against what Ask AI read: src/i.ts.",
        ]
    );
    assert!(card_lines("main", &[]).is_empty());
}

#[test]
fn several_files_of_a_kind_are_counted_and_the_first_three_named() {
    let changed = |names: &[&str]| -> Vec<Finding> {
        names
            .iter()
            .map(|name| of(name, Unseen::ChangedSinceRead))
            .collect()
    };
    assert_eq!(
        on_card(
            "fix/login",
            &changed(&["a.ts", "b.ts", "c.ts", "d.ts", "e.ts"])
        ),
        vec!["These 5 files changed on fix/login after Ask AI read them, and Ask AI's versions undo those changes: a.ts, b.ts, c.ts, 2 more files."]
    );
    assert_eq!(
        on_card("fix/login", &changed(&["a.ts", "b.ts", "c.ts", "d.ts"])),
        vec!["These 4 files changed on fix/login after Ask AI read them, and Ask AI's versions undo those changes: a.ts, b.ts, c.ts, 1 more file."]
    );
    // A path is data, drawn as it is.
    assert_eq!(
        on_card(
            "fix/_login_",
            &changed(&["src/__init__.py", "pages/[slug].tsx"])
        ),
        vec!["These 2 files changed on fix/_login_ after Ask AI read them, and Ask AI's versions undo those changes: src/__init__.py, pages/[slug].tsx."]
    );
    assert_eq!(
        card_lines("fix/login", &changed(&["a.ts"]))[0].to_json(),
        json!({
            "template": "These {{count}} files changed on {{branch}} after Ask AI read them, and Ask AI's versions undo those changes: {{files}}.",
            "count": 1,
            "values": {
                "branch": "fix/login",
                "files": { "list": [{ "template": "{{file}}", "values": { "file": "a.ts" } }] }
            }
        })
    );
}

#[test]
fn files_read_on_several_branches_are_said_to_be_read_on_another() {
    let findings = [of("a.ts", read_on("main")), of("b.ts", read_on("release"))];
    let lines = card_lines("fix/login", &findings);
    assert_eq!(
        lines[0].to_json()["values"]["readBranch"],
        json!({ "term": "another branch", "inSentence": true })
    );
    assert_eq!(
        english_lines(&lines),
        "Ask AI read these 2 files on another branch, but they are different on fix/login, so Ask AI's versions may undo changes made there: a.ts, b.ts."
    );
    let same = [of("a.ts", read_on("main")), of("b.ts", read_on("main"))];
    assert!(on_card("fix/login", &same)[0].contains("these 2 files on main, but"));
}

#[test]
fn a_long_name_is_written_by_its_end_on_the_card_alone() {
    let deep = format!("{}deep/Checkout.tsx", "very/".repeat(30));
    let written = name_on_card(&deep);
    assert_eq!(written.chars().count(), MAX_NAME_LENGTH);
    assert!(written.starts_with('\u{2026}') && written.ends_with("deep/Checkout.tsx"));
    assert_eq!(name_on_card("src/a.ts"), "src/a.ts");
    let emoji = format!("{}.md", "\u{1F600}".repeat(100));
    assert_eq!(name_on_card(&emoji).chars().count(), MAX_NAME_LENGTH);

    let branch = format!("feature/{}", "x".repeat(200));
    let findings = [of("a.ts", Unseen::ChangedSinceRead)];
    assert!(!on_card(&branch, &findings)[0].contains(&branch));
    assert!(told_model(ChangeKind::Commit, &branch, &findings, &[]).contains(&branch));
}

#[test]
fn an_action_that_was_not_made_says_the_reason_that_matters_most() {
    let of_kinds = |kinds: &[Unseen]| -> Vec<Finding> {
        kinds
            .iter()
            .map(|unseen| of("a.ts", unseen.clone()))
            .collect()
    };
    let why = |kind, kinds: &[Unseen]| why_not_made(kind, &of_kinds(kinds));
    assert_eq!(
        why(
            ChangeKind::Commit,
            &[Unseen::NotChecked, Unseen::ChangedSinceRead]
        ),
        Some("Not committed: a file changed on the branch after Ask AI read it.")
    );
    assert_eq!(
        why(
            ChangeKind::PullRequest,
            &[Unseen::NotChecked, Unseen::NotRead]
        ),
        Some("Not opened: Ask AI had not read a file the pull request replaces.")
    );
    assert_eq!(
        why(ChangeKind::Commit, &every_kind()),
        Some("Not committed: Ask AI's version of a file writes placeholders in place of values hidden from it.")
    );
    assert_eq!(why(ChangeKind::Commit, &[]), None);
}

#[test]
fn the_model_is_told_each_file_and_what_to_do() {
    let findings = [
        of("src/a.ts", Unseen::ChangedSinceRead),
        of("src/b.ts", read_on("main")),
        of("src/c.ts", Unseen::NotRead),
        of("src/d.ts", Unseen::NotChecked),
    ];
    let now = [(
        "src/d.ts".to_string(),
        FileNow::Unreadable("GitHub answered 502 for it.".to_string()),
    )];
    assert_eq!(
        told_model(ChangeKind::Commit, "fix/login", &findings, &now),
        [
            "Not done: nothing was committed to fix/login, because writing these files whole would undo or replace what you have not read there:",
            "- src/a.ts changed on fix/login after you last read it there.",
            "- src/b.ts: you read it on main, and it is different on fix/login.",
            "- src/c.ts is on fix/login, and you have not read it.",
            "- src/d.ts could not be checked on fix/login: GitHub answered 502 for it.",
            "Read each of these files on fix/login with read_code_file and branchName \"fix/login\", tell the user it changed since you read it or that you had not read it there, and write your change on each file as it is now.",
            "A file that could not be checked may simply be unreachable for a moment: propose the commit again; if it still cannot be checked, tell the user.",
        ]
        .join("\n")
    );
    let unchecked = told_model(ChangeKind::PullRequest, "main", &findings[3..], &[]);
    assert_eq!(
        unchecked,
        "Not done: no pull request was opened, because writing these files whole on top of main, the branch it starts from, would undo or replace what you have not read there:\n\
         - src/d.ts could not be checked on main: the code host could not be read.\n\
         A file that could not be checked may simply be unreachable for a moment: propose the pull request again; if it still cannot be checked, tell the user."
    );
}

#[test]
fn the_model_is_told_which_text_it_no_longer_has() {
    let told = |findings: &[Finding]| told_model(ChangeKind::Commit, "fix/login", findings, &[]);
    let because = |findings: &[Finding]| {
        told(findings)
            .lines()
            .next()
            .unwrap_or_default()
            .replace("Not done: nothing was committed to fix/login, because ", "")
    };
    let earlier = || of("src/a.ts", Unseen::ReadInEarlierAnswer);
    let left_out = || of("src/b.ts", Unseen::ReadEarlierInThisAnswer);
    let part = || of("src/c.ts", no_longer(vec![run(1, 400)]));
    assert_eq!(
        because(&[earlier()]),
        "you read these files in an earlier answer and no longer have their text:"
    );
    assert_eq!(
        because(&[left_out()]),
        "you read these files earlier in this answer and their text has been left out of this conversation since:"
    );
    assert_eq!(
        because(&[earlier(), left_out()]),
        "you read these files before and no longer have their text:"
    );
    assert_eq!(
        because(&[earlier(), part()]),
        "you read these files before and no longer have all of their text:"
    );
    assert_eq!(
        because(&[earlier(), of("src/d.ts", Unseen::NotRead)]),
        "writing these files whole would undo or replace what you have not read there, or no longer have:"
    );

    let told = told(&[
        part(),
        of(
            "src/e.ts",
            in_part(vec![run(1, 339), run(461, 2000)], vec![run(400, 400)]),
        ),
    ]);
    assert!(told.contains(
        "- src/c.ts has 2000 lines on fix/login, and you read lines 1-400 earlier and no longer have them."
    ));
    assert!(told.contains(
        "- src/e.ts has 2000 lines on fix/login, and you have not read lines 1-339 and 461-2000 of it; you read line 400 earlier and no longer have it."
    ));
    assert!(told.contains(
        "Read the lines you have not read of each file you read only part of, on fix/login with read_code_file, branchName \"fix/login\", startLine and endLine, and only then write the whole file: a commit replaces each file whole, so a line you have not read would be dropped from it."
    ));
    assert!(told.contains(
        "Read the lines you no longer have again now, on fix/login with read_code_file, branchName \"fix/login\", startLine and endLine, and write each file whole right after you read them: a commit replaces each file whole, and you no longer have the text you read of those lines before."
    ));
}

#[test]
fn the_model_is_told_which_placeholders_it_wrote_and_to_leave_the_file_to_a_person() {
    let findings = [
        of("src/a.ts", hidden(&[("[redacted-ip]", 1, 0, run(3, 3))])),
        of(
            "src/b.ts",
            hidden(&[
                ("[redacted]", 3, 2, run(7, 9)),
                ("[redacted-ip]", 1, 0, run(2, 2)),
            ]),
        ),
    ];
    let told = told_model(ChangeKind::PullRequest, "main", &findings, &[]);
    let lines: Vec<&str> = told.lines().collect();
    assert_eq!(
        lines[..3],
        [
            "Not done: no pull request was opened, because your version of these files writes placeholders where values were hidden from you:",
            "- src/a.ts: your version writes [redacted-ip] on line 3. These are placeholders for values hidden from you, and the file on main does not hold them.",
            "- src/b.ts: your version writes [redacted] 3 times, on lines 7-9, where the file on main has it twice; [redacted-ip] on line 2. These are placeholders for values hidden from you, and the file on main holds fewer of them.",
        ]
    );
    assert_eq!(lines.len(), 4);
    assert!(lines[3].contains("leave the change to src/a.ts and src/b.ts to a person"));
    assert!(lines[3].ends_with("tell them they can approve it with Ask to act."));

    let unread = [of(
        "src/a.ts",
        Unseen::ValuesHidden {
            placeholders_written: Vec::new(),
            branch_text_not_read: true,
        },
    )];
    assert!(told_model(ChangeKind::Commit, "main", &unread, &[]).contains(
        "- src/a.ts: your version writes placeholders for values hidden from you, and OneUptime could not read the file on main to see whether it holds them itself."
    ));
}

#[test]
fn a_change_that_is_refused_after_its_approval_says_how_to_propose_it_again() {
    let files = ["src/a.ts".to_string(), "src/b.ts".to_string()];
    assert_eq!(
        changed_since_shown(ChangeKind::Commit, "fix/login", &files),
        "Nothing was committed: src/a.ts, src/b.ts changed on fix/login after this commit was shown for approval, or could not be read there again, so committing it now could undo a change nobody saw. Read each of them again with read_code_file and branchName \"fix/login\", and propose the commit again on the files as they are now."
    );
    assert_eq!(
        changed_since_shown(ChangeKind::PullRequest, "main", &files[..1]),
        "No pull request was opened: src/a.ts changed on main after this pull request was shown for approval, or could not be read there again, so it could undo a change nobody saw. Read each of them again with read_code_file and branchName \"main\", and propose the pull request again on the files as they are now."
    );
    assert_eq!(
        values_not_written_back(ChangeKind::Commit, "fix/login", &files[..1]),
        "Nothing was committed: OneUptime could not write back the values hidden from you in src/a.ts as the file on fix/login has them, so committing it would put placeholders where those values are. Read each of them again with read_code_file and branchName \"fix/login\", keep each line with a placeholder exactly as you are shown it, and propose the commit again."
    );
    assert!(
        values_not_written_back(ChangeKind::PullRequest, "main", &files).ends_with(
            "so the pull request would put placeholders where those values are. Read each of them again with read_code_file and branchName \"main\", keep each line with a placeholder exactly as you are shown it, and propose the pull request again."
        )
    );
}

#[test]
fn a_pull_request_approved_anyway_tells_its_reviewer_which_files_to_look_at() {
    let findings = [
        of("src/a.ts", Unseen::ChangedSinceRead),
        of("src/b.ts", read_on("release")),
        of("src/__init__.py", Unseen::NotRead),
        of("a`b`c.md", Unseen::NotChecked),
        of("src/e.ts", in_part(vec![run(1, 339)], Vec::new())),
        of(
            "src/f.ts",
            hidden(&[
                ("[redacted-ip]", 1, 0, run(3, 3)),
                ("[redacted]", 1, 0, run(5, 6)),
            ]),
        ),
    ];
    assert_eq!(
        note_for_reviewer("main", &findings).unwrap_or_default(),
        [
            "**Check these files' diffs.** Before this was approved, OneUptime said AI's versions of them may undo or replace what it did not read:",
            "- `src/a.ts`: changed on `main` after AI read it.",
            "- `src/b.ts`: AI read it on `release`, and it is different on `main`.",
            "- `src/__init__.py`: AI did not read it before writing it.",
            "- `` a`b`c.md ``: OneUptime could not check it against what AI read.",
            "- `src/e.ts`: AI did not read lines 1-339 of its 2000 lines before writing the whole file.",
            "- `src/f.ts`: AI's version writes `[redacted-ip]` on line 3; `[redacted]` on lines 5-6, placeholders for values hidden from AI, where the real values belong.",
        ]
        .join("\n")
    );
    let had = [
        of("src/a.ts", Unseen::ReadInEarlierAnswer),
        of("src/b.ts", Unseen::ReadEarlierInThisAnswer),
        of("src/c.ts", no_longer(vec![run(7, 7)])),
        of("src/d.ts", in_part(vec![run(1, 9)], vec![run(10, 20)])),
    ];
    assert_eq!(
        note_for_reviewer("main", &had).unwrap_or_default(),
        [
            "**Check these files' diffs.** Before this was approved, OneUptime said AI's versions of them may undo or replace what it did not read, or no longer had:",
            "- `src/a.ts`: AI read it in an earlier answer and no longer had its text when it wrote the whole file.",
            "- `src/b.ts`: AI read it earlier in the same answer and no longer had its text when it wrote the whole file.",
            "- `src/c.ts`: AI read line 7 of its 2000 lines earlier and no longer had it when it wrote the whole file.",
            "- `src/d.ts`: AI did not read lines 1-9 of its 2000 lines before writing the whole file, and it read lines 10-20 earlier and no longer had them.",
        ]
        .join("\n")
    );
    assert_eq!(note_for_reviewer("main", &[]), None);
}
