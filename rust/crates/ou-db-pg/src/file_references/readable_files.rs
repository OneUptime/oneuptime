//! Which files of its records a read hands back (Node's `RelatedFileAccess`).
//!
//! A read that selects more of a record's file than its id - its bytes, its name, its type - gets
//! the file itself. Who may read the record is not always who may see the file: a record written
//! before records were held to their own files can name a file of another project. So a file is
//! handed back only to who may see it, by the rule the routes that serve files keep to:
//!
//! - a public file to everybody;
//! - a project's file to who may open that project in this request;
//! - a file uploaded in no project to the person who uploaded it;
//! - a person's own picture to everybody who reads that person;
//! - every file to OneUptime itself and to server admins.
//!
//! Any other is left out, and the rest of the record is answered as it is.

use std::collections::BTreeSet;

use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::{file_columns, normalized, owners_of, FileColumn, FileOwner, FileOwners, RootReader};
use crate::props::{DbError, InteractionProps};
use crate::query::is_selected;
use crate::relation_id;
use crate::service::PgRow;

/// Whose files a caller may see, who does not see every file (`RelatedFileReader`).
#[derive(Debug, PartialEq, Eq)]
struct FileReader {
    projects: BTreeSet<String>,
    person: Option<String>,
}

impl FileReader {
    /// Who `props` read as. What OneUptime reads for an audience is for everybody in one project,
    /// so it is held to that project's files.
    fn of(props: &InteractionProps) -> Self {
        if let Some(audience) = props.audience() {
            return Self {
                projects: BTreeSet::from([audience.project_id.to_string()]),
                person: None,
            };
        }
        let opened = props
            .user_tenant_access_permission
            .iter()
            .filter(|(_, access)| !access.is_sso_sign_in_awaited);
        Self {
            projects: opened.map(|(project, _)| normalized(project)).collect(),
            person: props.user_id.as_deref().map(normalized),
        }
    }

    /// Whether they may see `file`, named by a record that `named_by` owns.
    fn sees(&self, file: &FileOwners, named_by: Option<&FileOwner>) -> bool {
        let is_the_persons_own =
            named_by.is_some_and(|owner| matches!(owner, FileOwner::User(_)) && owner.owns(file));
        file.is_public
            || is_the_persons_own
            || match &file.project {
                Some(project) => self.projects.contains(project),
                None => self.person.is_some() && self.person == file.uploaded_by,
            }
    }
}

/// The columns of `table` that name files and of which `select` reads more than their ids. A file
/// selected as `true` is read by its id alone.
fn columns_reading_files(
    table: &PgTableDescriptor,
    select: &Map<String, Value>,
) -> Vec<&'static str> {
    let reads_more_than_ids = |column: &FileColumn| {
        select
            .get(column.relation)
            .and_then(Value::as_object)
            .is_some_and(|read| {
                read.iter()
                    .any(|(name, selected)| name != "_id" && is_selected(selected))
            })
    };
    file_columns(table)
        .into_iter()
        .filter(reads_more_than_ids)
        .map(|column| column.relation)
        .collect()
}

/// The files a column of a row holds: a list of them, or one.
fn files_in(held: &Value) -> &[Value] {
    match held {
        Value::Array(files) => files,
        one => std::slice::from_ref(one),
    }
}

fn id_of(file: &Value) -> Option<String> {
    let id = file.get("_id").and_then(relation_id::read)?;
    Some(normalized(&id))
}

/// Leaves out of `rows`, read from `table` with `select`, each file that `props` may not see: a
/// single one is unset, a list comes back without it. Who may see the files is read once for the
/// whole answer, and not at all when it holds none.
pub(crate) async fn keep_readable_files(
    reader: &(impl RootReader + Sync),
    table: &PgTableDescriptor,
    select: Option<&Map<String, Value>>,
    props: &InteractionProps,
    rows: &mut [PgRow],
) -> Result<(), DbError> {
    let Some(select) = select.filter(|_| !props.reads_everything()) else {
        return Ok(());
    };
    let columns = columns_reading_files(table, select);
    let ids: BTreeSet<Uuid> = rows
        .iter()
        .flat_map(|row| columns.iter().filter_map(move |column| row.get(*column)))
        .flat_map(files_in)
        .filter_map(|file| Uuid::parse_str(&id_of(file)?).ok())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let caller = FileReader::of(props);
    let owners = owners_of(reader, ids).await?;
    for row in rows {
        let named_by = FileOwner::of(table, row);
        let is_seen = |file: &Value| {
            id_of(file)
                .and_then(|id| owners.get(&id))
                .is_some_and(|file| caller.sees(file, named_by.as_ref()))
        };
        for column in columns.iter().copied() {
            let held = row.get(column);
            let is_left_out = held.is_some_and(|held| held.is_object() && !is_seen(held));
            if let Some(Value::Array(files)) = row.get_mut(column) {
                files.retain(is_seen);
            } else if is_left_out {
                row.remove(column);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use crate::props::UserTenantAccessPermission;
    use crate::read_audience::ReadAudience;
    use parking_lot::Mutex;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER: &str = "22222222-2222-4222-8222-222222222222";
    const ADA: &str = "33333333-3333-4333-8333-333333333333";
    const BEA: &str = "44444444-4444-4444-8444-444444444444";

    /// A file of the project, two of the other one, and what each person uploaded in none.
    const OURS: &str = "a1111111-1111-4111-8111-111111111111";
    const THEIRS: &str = "a2222222-2222-4222-8222-222222222222";
    const THEIR_PUBLIC: &str = "a2222222-2222-4222-8222-2222222222ff";
    const ADAS: &str = "a3333333-3333-4333-8333-333333333333";
    const BEAS: &str = "a4444444-4444-4444-8444-444444444444";
    /// An id no file has.
    const NO_FILE: &str = "a9999999-9999-4999-8999-999999999999";

    fn stored(id: &str) -> Option<Value> {
        let (project, uploaded_by, is_public) = match id {
            OURS => (Some(PROJECT), BEA, false),
            THEIRS => (Some(OTHER), BEA, false),
            THEIR_PUBLIC => (Some(OTHER), BEA, true),
            ADAS => (None, ADA, false),
            BEAS => (None, BEA, false),
            _ => return None,
        };
        Some(json!({
            "_id": id, "projectId": project, "createdByUserId": uploaded_by, "isPublic": is_public
        }))
    }

    /// The files there are, and each question about them: the ids, and the columns it reads.
    #[derive(Default)]
    struct Files {
        asked: Mutex<Vec<(Vec<String>, Vec<String>)>>,
        is_down: bool,
    }

    impl RootReader for Files {
        async fn rows_by_id(
            &self,
            table: &'static PgTableDescriptor,
            ids: &[Uuid],
            select: Map<String, Value>,
        ) -> Result<Vec<PgRow>, DbError> {
            assert_eq!(table.table_name, "File");
            if self.is_down {
                return Err(DbError::Database("no database".to_string()));
            }
            let ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
            let found = ids.iter().filter_map(|id| stored(id));
            let found = found.filter_map(|file| file.as_object().cloned()).collect();
            self.asked
                .lock()
                .push((ids, select.keys().cloned().collect()));
            Ok(found)
        }
    }

    /// Who may open `projects`, and is `person`.
    fn caller(projects: &[&str], person: Option<&str>) -> InteractionProps {
        let access = |project: &&str| (project.to_string(), UserTenantAccessPermission::default());
        InteractionProps {
            user_id: person.map(str::to_string),
            user_tenant_access_permission: projects.iter().map(access).collect(),
            ..InteractionProps::public()
        }
    }

    fn file(id: &str) -> Value {
        json!({ "_id": id, "name": "shot.png" })
    }

    /// The names under `column` of `row`: the ids of its files, or none when it is unset.
    fn left(row: &PgRow, column: &str) -> Option<Vec<String>> {
        let files = files_in(row.get(column)?);
        Some(files.iter().filter_map(id_of).collect())
    }

    /// What a read of `rows` of `table` that selects `column` with its name hands `props`.
    async fn answer(
        files: &Files,
        (table, column): (&str, &str),
        rows: &[Value],
        props: &InteractionProps,
    ) -> Result<Vec<PgRow>, DbError> {
        let select = json!({ "name": true, column: { "_id": true, "name": true } });
        let mut rows: Vec<PgRow> = rows
            .iter()
            .filter_map(|row| row.as_object().cloned())
            .collect();
        let table = find_table(table).ok_or_else(|| DbError::NotFound(table.to_string()))?;
        keep_readable_files(files, table, select.as_object(), props, &mut rows).await?;
        Ok(rows)
    }

    /// Which of `named` a status page's logo is handed to `props` as, one page for each.
    async fn logos_seen(named: &[&str], props: &InteractionProps) -> Result<Vec<String>, DbError> {
        let page =
            |id: &&str| json!({ "_id": PROJECT, "projectId": PROJECT, "logoFile": file(id) });
        let pages: Vec<Value> = named.iter().map(page).collect();
        let read = answer(&Files::default(), ("StatusPage", "logoFile"), &pages, props).await?;
        let seen = read.iter().filter_map(|page| left(page, "logoFile"));
        Ok(seen.flatten().collect())
    }

    #[test]
    fn a_caller_reads_as_the_projects_they_may_open_and_as_themselves() {
        let reader = |projects: &[&str], person: Option<&str>| FileReader {
            projects: projects.iter().map(|project| project.to_string()).collect(),
            person: person.map(str::to_string),
        };
        let member = caller(&[PROJECT], Some(ADA));
        assert_eq!(FileReader::of(&member), reader(&[PROJECT], Some(ADA)));
        let across = InteractionProps {
            is_multi_tenant_request: true,
            ..caller(&[PROJECT, OTHER], Some(ADA))
        };
        assert_eq!(
            FileReader::of(&across),
            reader(&[PROJECT, OTHER], Some(ADA))
        );

        // A key, and a step of a workflow, read as their project and as no person.
        let mut key = InteractionProps::for_api_key(PROJECT, BEA, None::<String>);
        key.user_tenant_access_permission = caller(&[PROJECT], None).user_tenant_access_permission;
        assert_eq!(FileReader::of(&key), reader(&[PROJECT], None));
        let step = InteractionProps {
            workflow_id: Some(BEA.to_string()),
            ..caller(&[PROJECT], None)
        };
        assert_eq!(FileReader::of(&step), reader(&[PROJECT], None));

        // A project the request only names, or one that waits for a sign-in, is not open to it.
        let named = InteractionProps::for_user(ADA, Some(PROJECT));
        assert_eq!(FileReader::of(&named), reader(&[], Some(ADA)));
        let mut awaited = caller(&[PROJECT, OTHER], Some(ADA));
        if let Some(access) = awaited.user_tenant_access_permission.get_mut(OTHER) {
            access.is_sso_sign_in_awaited = true;
        }
        assert_eq!(FileReader::of(&awaited), reader(&[PROJECT], Some(ADA)));
        assert_eq!(
            FileReader::of(&InteractionProps::public()),
            reader(&[], None)
        );

        let audience = ReadAudience::of_project(Uuid::from_u128(7)).read_props();
        let seven = Uuid::from_u128(7).to_string();
        assert_eq!(FileReader::of(&audience), reader(&[&seven], None));
    }

    #[test]
    fn a_select_reads_files_when_it_reads_more_than_their_ids() -> TestResult {
        let read = |table: &str, select: Value| -> Result<Vec<&'static str>, String> {
            let table = find_table(table).ok_or("no such table")?;
            let select = select.as_object().cloned().unwrap_or_default();
            Ok(columns_reading_files(table, &select))
        };
        for column in ["file", "name", "fileType", "slug"] {
            let select = json!({ "name": true, "logoFile": { "_id": true, column: true } });
            assert_eq!(read("StatusPage", select)?, ["logoFile"], "{column}");
        }
        let attachments = json!({ "attachments": { "name": true } });
        assert_eq!(read("IncidentPublicNote", attachments)?, ["attachments"]);
        for ids in [
            json!({ "logoFile": { "_id": true } }),
            json!({ "logoFile": true }),
            json!({ "logoFile": { "_id": true, "file": false, "name": null } }),
            json!({ "logoFileId": true, "name": true }),
            json!({}),
        ] {
            assert!(read("StatusPage", ids.clone())?.is_empty(), "{ids}");
        }
        assert!(read(
            "Label",
            json!({ "name": true, "project": { "name": true } })
        )?
        .is_empty());

        let every_file = [
            "coverImageFile",
            "darkThemeLogoFile",
            "faviconFile",
            "logoFile",
        ];
        let select = every_file.map(|column| (column.to_string(), json!({ "file": true })));
        let mut found = read("StatusPage", Value::Object(select.into_iter().collect()))?;
        found.sort_unstable();
        assert_eq!(found, every_file);
        Ok(())
    }

    #[tokio::test]
    async fn a_file_is_handed_to_who_may_see_it() -> TestResult {
        let named = [OURS, THEIRS, THEIR_PUBLIC, ADAS, BEAS, NO_FILE];
        let member = caller(&[PROJECT], Some(ADA));
        assert_eq!(
            logos_seen(&named, &member).await?,
            [OURS, THEIR_PUBLIC, ADAS]
        );
        let across = caller(&[PROJECT, OTHER], Some(ADA));
        let seen = [OURS, THEIRS, THEIR_PUBLIC, ADAS];
        assert_eq!(logos_seen(&named, &across).await?, seen);
        // A key uploads nothing outside its project.
        let key = caller(&[PROJECT], None);
        assert_eq!(logos_seen(&named, &key).await?, [OURS, THEIR_PUBLIC]);
        // Ids are the same in any case.
        let in_capitals = caller(&[&PROJECT.to_uppercase()], Some(&ADA.to_uppercase()));
        let named_in_capitals = [OURS.to_uppercase(), ADAS.to_uppercase()];
        let named_in_capitals = named_in_capitals.each_ref().map(String::as_str);
        assert_eq!(
            logos_seen(&named_in_capitals, &in_capitals).await?,
            [OURS, ADAS]
        );

        let outsider = caller(&["55555555-5555-4555-8555-555555555555"], Some(BEA));
        assert_eq!(logos_seen(&named, &outsider).await?, [THEIR_PUBLIC, BEAS]);
        let nobody = InteractionProps::public();
        assert_eq!(logos_seen(&named, &nobody).await?, [THEIR_PUBLIC]);
        Ok(())
    }

    /// The picture of a person goes to whoever reads them, whatever project it was uploaded in.
    /// One that somebody else uploaded is no picture of theirs.
    #[tokio::test]
    async fn a_person_is_read_with_their_own_picture() -> TestResult {
        for (person, picture, is_seen) in [
            (BEA, THEIRS, true),
            (BEA, BEAS, true),
            (ADA, THEIRS, false),
            (ADA, BEAS, false),
        ] {
            let row = json!({ "_id": person, "profilePictureFile": file(picture) });
            let column = ("User", "profilePictureFile");
            let nobody = InteractionProps::public();
            let read = answer(&Files::default(), column, &[row], &nobody).await?;
            let shown = read[0].contains_key("profilePictureFile");
            assert_eq!(shown, is_seen, "{picture} of {person}");
        }
        // Only of a person: who uploaded the logo of a page says nothing about who sees it.
        let page = json!({ "_id": BEA, "projectId": PROJECT, "logoFile": file(THEIRS) });
        let member = caller(&[PROJECT], Some(BEA));
        let read = answer(
            &Files::default(),
            ("StatusPage", "logoFile"),
            &[page],
            &member,
        )
        .await?;
        assert_eq!(left(&read[0], "logoFile"), None);
        Ok(())
    }

    #[tokio::test]
    async fn the_rest_of_a_record_and_of_a_list_stays_as_it_is() -> TestResult {
        let member = caller(&[PROJECT], Some(ADA));
        let files = Files::default();
        let page = |logo: Value| json!({ "_id": ADA, "projectId": PROJECT, "name": "Acme", "logoFileId": THEIRS, "logoFile": logo });
        let pages = [page(file(THEIRS)), page(file(OURS)), page(Value::Null)];
        let read = answer(&files, ("StatusPage", "logoFile"), &pages, &member).await?;
        let mut without = pages[0].clone();
        without.as_object_mut().ok_or("no page")?.remove("logoFile");
        assert_eq!(json!(read), json!([without, pages[1], pages[2]]));

        let attached = [OURS, THEIRS, ADAS, BEAS, THEIR_PUBLIC, NO_FILE].map(file);
        let note =
            json!({ "_id": ADA, "projectId": PROJECT, "note": "Mended", "attachments": attached });
        let empty = json!({ "_id": BEA, "projectId": PROJECT, "note": "Seen", "attachments": [] });
        let notes = [note, empty.clone()];
        let read = answer(
            &files,
            ("IncidentPublicNote", "attachments"),
            &notes,
            &member,
        )
        .await?;
        assert_eq!(read[0]["note"], "Mended");
        assert_eq!(
            read[0]["attachments"],
            json!([OURS, ADAS, THEIR_PUBLIC].map(file))
        );
        assert_eq!(json!(read[1]), empty);
        Ok(())
    }

    #[tokio::test]
    async fn who_may_see_the_files_is_asked_once_and_without_their_bytes() -> TestResult {
        let files = Files::default();
        let member = caller(&[PROJECT], Some(ADA));
        let table = find_table("StatusPage").ok_or("no such table")?;
        let select = json!({ "logoFile": { "file": true }, "faviconFile": { "file": true } });
        let page = |logo: &str, favicon: &str| json!({ "_id": ADA, "projectId": PROJECT, "logoFile": file(logo), "faviconFile": file(favicon) });
        let pages = [page(OURS, THEIRS), page(OURS, OURS)];
        let rows = || -> Vec<PgRow> {
            let rows = pages.iter().filter_map(|page| page.as_object().cloned());
            rows.collect()
        };
        let mut read = rows();
        keep_readable_files(&files, table, select.as_object(), &member, &mut read).await?;
        let about = |column: &str| column.to_string();
        let columns = ["_id", "createdByUserId", "isPublic", "projectId"].map(about);
        let asked = vec![([OURS, THEIRS].map(about).to_vec(), columns.to_vec())];
        assert_eq!(*files.asked.lock(), asked);

        // Nothing is asked where every file is the reader's to see, or where none is read.
        for everybody in [
            InteractionProps::root(),
            InteractionProps::master_admin(Some(ADA)),
        ] {
            let mut read = rows();
            keep_readable_files(&files, table, select.as_object(), &everybody, &mut read).await?;
            assert_eq!(read, rows());
        }
        for select in [
            None,
            json!({ "logoFile": true, "faviconFile": { "_id": true } }).as_object(),
        ] {
            let mut read = rows();
            keep_readable_files(&files, table, select, &member, &mut read).await?;
            assert_eq!(read, rows());
        }
        for none in [
            json!({ "_id": ADA, "logoFile": null }),
            json!({ "_id": ADA }),
        ] {
            let mut read: Vec<PgRow> = none.as_object().cloned().into_iter().collect();
            keep_readable_files(&files, table, select.as_object(), &member, &mut read).await?;
            assert_eq!(json!(read), json!([none]));
        }
        assert_eq!(files.asked.lock().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_read_fails_when_who_may_see_its_files_cannot_be_read() {
        let files = Files {
            is_down: true,
            ..Files::default()
        };
        let page = json!({ "_id": ADA, "projectId": PROJECT, "logoFile": file(OURS) });
        let member = caller(&[PROJECT], Some(ADA));
        let read = answer(&files, ("StatusPage", "logoFile"), &[page], &member).await;
        assert!(matches!(read, Err(DbError::Database(_))), "{read:?}");
    }
}
