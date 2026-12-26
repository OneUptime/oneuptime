//! The files a call asks to have written (Node's `parseFileChanges`). All of it is the model's,
//! so each is checked: a few files in one commit, each whole, not too large, and at a path of
//! the repository.

use std::collections::HashSet;

use ou_code_host::hosts::writes::CodeHostFileWrite;
use serde_json::{json, Map, Value};

use crate::prompt_text::find_note;
use crate::tool_serialize::arg_string;

/// The most files one commit writes (`MAX_FILES_PER_COMMIT`): a chat makes a focused change, and
/// each file takes requests to the code host within one call.
const MAX_FILES_PER_COMMIT: usize = 10;
/// The largest file one writes, in bytes (`MAX_FILE_BYTES`).
const MAX_FILE_BYTES: usize = 256 * 1024;

/// What `changes` takes (`FileChangesSchema`).
pub(super) fn changes_schema() -> Value {
    json!({
        "type": "array",
        "description": "The files to write. Each entry replaces that file's ENTIRE contents, so send the complete new file, not a diff or a fragment. Read the file with read_code_file first so you do not destroy code you never saw.",
        "items": {
            "type": "object",
            "properties": {
                "filePath": {
                    "type": "string",
                    "description": "Repository-relative path, e.g. 'src/billing/charge.ts'. A path that does not exist yet creates a new file."
                },
                "content": {
                    "type": "string",
                    "description": "The complete new contents of the file."
                }
            },
            "required": ["filePath", "content"]
        }
    })
}

/// Whether `path`, without a slash before it, names a file inside the repository: no step out of
/// it, no empty one, and nothing git does not take in a name.
fn is_repository_path(path: &str) -> bool {
    !path.contains(['\0', '\\'])
        && path
            .split('/')
            .all(|part| !matches!(part.trim(), "" | "." | ".."))
}

/// The files `args` asks to write, or what the model did wrong.
pub(super) fn read_changes(args: &Map<String, Value>) -> Result<Vec<CodeHostFileWrite>, String> {
    let asked = args
        .get("changes")
        .and_then(Value::as_array)
        .filter(|asked| !asked.is_empty())
        .ok_or("changes is required: a non-empty array of { filePath, content } objects.")?;
    if asked.len() > MAX_FILES_PER_COMMIT {
        return Err(format!(
            "A single commit may change at most {MAX_FILES_PER_COMMIT} files (got {}). Make a smaller, focused change.",
            asked.len()
        ));
    }
    let mut changes = Vec::with_capacity(asked.len());
    let mut paths = HashSet::new();
    for one in asked {
        let one = one.as_object();
        let asked_path = one
            .and_then(|one| arg_string(one, "filePath"))
            .ok_or("Every entry in changes needs a non-empty filePath.")?;
        // An empty text is a file's text too.
        let content = one
            .and_then(|one| one.get("content"))
            .and_then(Value::as_str)
            .ok_or_else(|| format!("The change for \"{asked_path}\" needs a content string holding the file's complete new contents."))?;
        if content.len() > MAX_FILE_BYTES {
            return Err(format!(
                "\"{asked_path}\" is larger than the {}KB per-file limit for chat-authored commits.",
                MAX_FILE_BYTES / 1024
            ));
        }
        // A read leaves a file's embedded data out and says so in a note: a file written back
        // with the note in it would lose the data.
        if let Some(note) = find_note(content) {
            return Err(format!(
                "The new contents of \"{asked_path}\" contain \"{note}\". You were shown that note in place of an image or other data embedded in the file, which you cannot read, and writing it would replace the data. Leave this file to a person, or change only files without embedded data."
            ));
        }
        let path = asked_path.trim_start_matches('/');
        if !is_repository_path(path) {
            return Err(format!(
                "\"{asked_path}\" is not a valid repository-relative path."
            ));
        }
        if !paths.insert(path) {
            return Err(format!(
                "\"{path}\" appears twice in changes; each file may be written once per commit."
            ));
        }
        changes.push(CodeHostFileWrite {
            file_path: path.to_string(),
            content: content.to_string(),
        });
    }
    Ok(changes)
}

/// The files of a change, one to a line (`describeChanges`).
pub(super) fn listed(changes: &[CodeHostFileWrite]) -> String {
    let lines: Vec<String> = changes
        .iter()
        .map(|file| format!("- {}", file.file_path))
        .collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(changes: Value) -> Result<Vec<CodeHostFileWrite>, String> {
        read_changes(&Map::from_iter([("changes".to_string(), changes)]))
    }

    fn one(path: &str, content: &str) -> Value {
        json!([{ "filePath": path, "content": content }])
    }

    #[test]
    fn each_file_is_read_whole_with_its_path_in_the_repository() -> Result<(), String> {
        let changes = read(json!([
            { "filePath": " //src/a.ts ", "content": "export {};\n" },
            { "filePath": "app/[...slug]/page.tsx", "content": "" },
        ]))?;
        assert_eq!(changes[0].content, "export {};\n");
        assert_eq!(changes[1].content, "");
        assert_eq!(listed(&changes), "- src/a.ts\n- app/[...slug]/page.tsx");
        Ok(())
    }

    #[test]
    fn what_the_model_did_wrong_is_said_to_it() {
        let none = "changes is required: a non-empty array of { filePath, content } objects.";
        for changes in [json!(null), json!("src/a.ts"), json!([])] {
            assert_eq!(read(changes), Err(none.to_string()));
        }
        assert_eq!(read_changes(&Map::new()), Err(none.to_string()));

        let many: Vec<Value> = (0..11)
            .map(|n| json!({ "filePath": format!("f{n}.ts"), "content": "x" }))
            .collect();
        assert_eq!(
            read(json!(many)),
            Err("A single commit may change at most 10 files (got 11). Make a smaller, focused change.".to_string())
        );
        for changes in [
            json!(["src/a.ts"]),
            json!([{ "content": "x" }]),
            one("  ", "x"),
        ] {
            assert_eq!(
                read(changes),
                Err("Every entry in changes needs a non-empty filePath.".to_string())
            );
        }
        for changes in [
            json!([{ "filePath": "a.ts" }]),
            json!([{ "filePath": "a.ts", "content": 7 }]),
        ] {
            assert_eq!(
                read(changes),
                Err("The change for \"a.ts\" needs a content string holding the file's complete new contents.".to_string())
            );
        }
        assert_eq!(
            read(json!([
                { "filePath": "/src/a.ts", "content": "1" },
                { "filePath": "src/a.ts", "content": "2" },
            ])),
            Err(
                "\"src/a.ts\" appears twice in changes; each file may be written once per commit."
                    .to_string()
            )
        );
    }

    #[test]
    fn a_file_has_a_limit_of_its_size_in_bytes() {
        assert!(read(one("a.ts", &"é".repeat(MAX_FILE_BYTES / 2))).is_ok());
        assert_eq!(
            read(one("a.ts", &"é".repeat(MAX_FILE_BYTES / 2 + 1))),
            Err(
                "\"a.ts\" is larger than the 256KB per-file limit for chat-authored commits."
                    .to_string()
            )
        );
    }

    #[test]
    fn a_path_that_leaves_the_repository_or_names_no_file_is_refused() {
        for path in [
            "../a.ts",
            "src/../../a.ts",
            "src/..",
            "./a.ts",
            "src//a.ts",
            "src/",
            "/",
            "src\\a.ts",
            "src/a\0.ts",
        ] {
            assert_eq!(
                read(one(path, "x")),
                Err(format!(
                    "\"{path}\" is not a valid repository-relative path."
                ))
            );
        }
        for path in ["a..b.ts", ".github/CODEOWNERS", "docs/[...all].md"] {
            assert!(read(one(path, "x")).is_ok(), "{path}");
        }
    }

    #[test]
    fn a_note_left_in_place_of_embedded_data_is_never_written() {
        assert_eq!(
            read(one("logo.css", "a { b: url([image omitted: PNG, 2 KB]) }")),
            Err("The new contents of \"logo.css\" contain \"[image omitted: PNG, 2 KB]\". You were shown that note in place of an image or other data embedded in the file, which you cannot read, and writing it would replace the data. Leave this file to a person, or change only files without embedded data.".to_string())
        );
    }
}
