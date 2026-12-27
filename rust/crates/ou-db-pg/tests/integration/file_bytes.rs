//! What a stored file holds - a page's logo, the attachment of a note, the evidence of a security
//! case - goes to nobody but those who may read what it belongs to. A statement that reads it names
//! the project or the person the file has to be of. A few read a file by its id alone, for the
//! places listed here, each of which asks whose file it is before it hands it on.

use super::sources::{compare, items_of, literals, sources};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The statements that read a file by its id alone, and what they are for.
const READ_BY_ID_ALONE: [(&str, &str, &str); 7] = [
    (
        "crates/ou-db-pg/src/custom_field_files.rs",
        "uploaded_files",
        "a file that a custom field names: whose it is, and its first bytes, which say what it is",
    ),
    (
        "crates/ou-db-pg/src/stored_files.rs",
        "size_of_files",
        "how large files are together, before they are read",
    ),
    (
        "crates/ou-domain-core/src/pg_store/settings.rs",
        "FILE_COLUMNS",
        "get_file_by_id",
    ),
    (
        "crates/ou-domain-core/src/pg_store/users.rs",
        "write_picture",
        "whether somebody uploads the picture that they have already",
    ),
    (
        "crates/ou-domain-incidents/src/pg/incidents/records_notes.rs",
        "get_file_impl",
        "get_file",
    ),
    (
        "crates/ou-domain-platform/src/pg_files.rs",
        "read_file",
        "get_file and pg_image_of",
    ),
    (
        "crates/ou-model-hooks/src/form/hooks.rs",
        "load_file_facts",
        "a file that a form shows: whose it is, its type and its size",
    ),
];

/// The functions that read a file by its id alone, or by the secret of its address.
const READERS: [&str; 6] = [
    "get_file_by_id",
    "get_file_by_access_token",
    "get_file",
    "get_file_impl",
    "pg_get_file",
    "read_file",
];

/// Who asks them, and how each knows that the file may go to whoever asked.
const ASK_WHOSE_IT_IS: [(&str, &str, &str); 9] = [
    (
        "crates/ou-domain-core/src/files_settings/mod.rs",
        "get_image_by_token",
        "public, or shown to its uploader and to readers of a record of its project",
    ),
    (
        "crates/ou-domain-core/src/files_settings/mod.rs",
        "get_public_image_by_id",
        "public files only",
    ),
    (
        "crates/ou-domain-core/src/files_settings/mod.rs",
        "download_custom_field_file",
        "held by the record that was read, and of its project",
    ),
    (
        "crates/ou-domain-core/src/monitors_probes/groups_probes_captures.rs",
        "packet_capture_download",
        "of the capture's project",
    ),
    (
        "crates/ou-domain-core/src/pg_store/users.rs",
        "profile_picture",
        "uploaded by the person it shows",
    ),
    (
        "crates/ou-domain-incidents/src/postmortem.rs",
        "find_project_attachment",
        "attached to the record that was read, and of its project",
    ),
    (
        "crates/ou-domain-platform/src/pg_files.rs",
        "pg_image_of",
        "found with its page's or dashboard's project",
    ),
    (
        "crates/ou-domain-platform/src/status_page_content/handlers.rs",
        "load_project_owned_attached_file",
        "attached to the record that was read, and of its project",
    ),
    (
        "crates/ou-domain-platform/src/status_pages_forms/status_pages.rs",
        "project_attachment",
        "attached to the record that was read, and of its project",
    ),
];

/// Whether `statement` reads what files hold: their column `file`, which is not a name it gives
/// to a table.
fn reads_what_files_hold(statement: &str) -> bool {
    let is_of_files = ["FROM", "JOIN"]
        .iter()
        .any(|from| statement.contains(&format!("{from} \"File\"")));
    let mut columns = statement.match_indices("\"file\"").filter(|(at, name)| {
        !statement[at + name.len()..].starts_with('.')
            && !statement[..*at].ends_with("\"File\" AS ")
    });
    is_of_files && columns.next().is_some()
}

/// Whether `statement` says whose the file has to be.
fn names_the_owner(statement: &str) -> bool {
    [
        "\"projectId\" =",
        "\"projectId\"::text =",
        "\"createdByUserId\" =",
    ]
    .iter()
    .any(|owner| statement.contains(owner))
}

#[test]
fn a_statement_that_reads_what_files_hold_names_whose_they_are() -> TestResult {
    let mut statements = 0;
    let mut by_id = Vec::new();
    for (place, source) in sources()? {
        for (range, statement) in literals(&source) {
            if !reads_what_files_hold(&statement) {
                continue;
            }
            statements += 1;
            if !names_the_owner(&statement) {
                let around = items_of(&source[..range.start]).pop();
                let item = around.map_or(String::new(), |(name, _)| name.to_string());
                by_id.push((place.clone(), item, statement.to_string()));
            }
        }
    }
    assert!(statements > 10, "{statements} statements");
    let (unknown, gone) = compare(&by_id, &READ_BY_ID_ALONE);
    assert!(
        unknown.is_empty() && gone.is_empty(),
        "name the project or the person in the statement, or list it in READ_BY_ID_ALONE with \
         what it is for: {unknown:#?}, listed and gone: {gone:#?}"
    );
    Ok(())
}

#[test]
fn whoever_reads_a_file_by_its_id_alone_asks_whose_it_is() -> TestResult {
    let mut asking = Vec::new();
    for (place, source) in sources()? {
        if !place.contains("/ou-domain-") {
            continue;
        }
        for (item, code) in items_of(&source) {
            let mut readers = READERS.iter();
            if !READERS.contains(&item)
                && readers.any(|reader| code.contains(&format!(".{reader}(")))
            {
                asking.push((place.clone(), item.to_string(), ()));
            }
        }
    }
    let (unknown, gone) = compare(&asking, &ASK_WHOSE_IT_IS);
    assert!(
        unknown.is_empty() && gone.is_empty(),
        "compare whose the file is before handing it on, and list the place in ASK_WHOSE_IT_IS \
         with how: {unknown:#?}, listed and gone: {gone:#?}"
    );
    Ok(())
}
