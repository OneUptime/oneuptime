//! What names a file, what a field refuses and in which words, and how much fits.

use super::*;

const PROJECT: Uuid = Uuid::from_u128(1);
const FILE: Uuid = Uuid::from_u128(0xa1);

fn file_of(size: u64) -> Value {
    json!({ "fileId": Uuid::new_v4().to_string(), "name": "a.txt", "size": size })
}

/// A text file of the project.
fn uploaded() -> UploadedFile {
    UploadedFile {
        id: FILE,
        name: "notes.txt".to_string(),
        file_type: "text/plain".to_string(),
        project_id: Some(PROJECT),
        size: 5,
        head: b"notes".to_vec(),
    }
}

#[test]
fn a_file_is_named_by_its_id_in_every_way_a_client_holds_it() {
    let id = FILE.to_string();
    for entry in [
        json!(id),
        json!(format!(" {} ", id.to_uppercase())),
        json!({ "_type": "ObjectID", "value": id }),
        json!({ "fileId": id }),
        json!({ "fileId": { "_type": "ObjectID", "value": id }, "name": "a.txt" }),
        json!({ "_id": id }),
        json!({ "id": id, "name": "a.txt" }),
        json!({ "fileId": "", "_id": id }),
    ] {
        assert_eq!(read_file_id(&entry), Some(FILE), "{entry}");
    }
    for entry in [
        json!(null),
        json!(7),
        json!("notes.txt"),
        json!([id]),
        json!({ "name": id }),
        json!({ "fileId": "notes.txt" }),
    ] {
        assert_eq!(read_file_id(&entry), None, "{entry}");
    }
}

#[test]
fn a_field_that_is_sent_something_else_than_it_holds_says_what_to_send() {
    let ids: Vec<Uuid> = (0..11).map(|id| Uuid::from_u128(0xf0 + id)).collect();
    let texts: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    let one = r#""Contract" holds one file: send the file's id, or { "fileId": "<id>" }."#;
    let list =
        r#""Contract" holds a list of files: send a list of file ids, or of { "fileId": "<id>" }."#;
    let cases: [(Holds, Value, &[Uuid], Option<&str>); 9] = [
        (Holds::One, json!(texts[0]), &ids[..1], None),
        (Holds::One, json!([texts[0]]), &ids[..1], Some(one)),
        (Holds::One, json!("notes.txt"), &[], Some(one)),
        (Holds::One, json!({ "name": "notes.txt" }), &[], Some(one)),
        (Holds::Several, json!(texts[0]), &ids[..1], None),
        (Holds::Several, json!(texts[..10]), &ids[..10], None),
        (
            Holds::Several,
            json!([texts[0], "notes.txt"]),
            &ids[..1],
            Some(list),
        ),
        (
            Holds::Several,
            json!([texts[0], { "fileId": texts[0] }]),
            &ids[..1],
            Some(r#""Contract" lists the same file more than once."#),
        ),
        (
            Holds::Several,
            json!(texts),
            &ids[..10],
            Some(r#""Contract" holds at most 10 files, but was sent 11."#),
        ),
    ];
    for (holds, value, files, wrong) in cases {
        let named = holds.files_named("Contract", &value);
        let expected = (files.to_vec(), wrong.map(str::to_string));
        assert_eq!(named, expected, "{holds:?} {value}");
    }
}

#[test]
fn very_many_files_of_a_value_are_read_in_a_time_in_line_with_their_number() {
    let mut ids = ou_testkit::very_many_ids();
    ids.extend_from_within(..1);
    let (files, wrong) = Holds::Several.files_named("Contract", &json!(ids));
    assert_eq!(files.len(), CUSTOM_FIELD_MAX_FILES);
    let repeated = r#""Contract" lists the same file more than once."#;
    assert_eq!(wrong.as_deref(), Some(repeated));
}

#[test]
fn a_field_takes_a_file_of_its_project_that_is_what_it_says() {
    let not_found = r#"One of the files for "Contract" could not be found. Upload it again."#;
    let why = |file: Option<&UploadedFile>, project| why_not_taken("Contract", file, project);
    let ours = Some(PROJECT);
    assert_eq!(why(Some(&uploaded()), ours), None);
    let largest = UploadedFile {
        file_type: " Text/Plain ".to_string(),
        size: 10 * 1024 * 1024,
        ..uploaded()
    };
    assert_eq!(why(Some(&largest), ours), None);

    // One that is not there, another project's and one of none are answered alike.
    let of_none = UploadedFile {
        project_id: None,
        ..uploaded()
    };
    for (file, project) in [
        (None, ours),
        (Some(&uploaded()), Some(Uuid::from_u128(2))),
        (Some(&of_none), ours),
        (Some(&of_none), None),
    ] {
        assert_eq!(why(file, project).as_deref(), Some(not_found));
    }
    let refused = [
        (
            UploadedFile {
                size: 10 * 1024 * 1024 + 1,
                ..uploaded()
            },
            r#""notes.txt" is larger than 10 MB, the most a file in "Contract" can be."#,
        ),
        (
            UploadedFile {
                name: "logo.svg".to_string(),
                file_type: "image/svg+xml".to_string(),
                ..uploaded()
            },
            r#""Contract" does not take files like "logo.svg". It takes documents, spreadsheets, presentations, pictures, text, ZIP archives and packet captures."#,
        ),
        (
            UploadedFile {
                name: "report.pdf".to_string(),
                file_type: "application/pdf".to_string(),
                head: b"<html>".to_vec(),
                ..uploaded()
            },
            r#""report.pdf" does not hold what its type says. Upload the file as it was saved, not renamed."#,
        ),
    ];
    for (file, reason) in refused {
        assert_eq!(why(Some(&file), ours).as_deref(), Some(reason));
    }
}

#[test]
fn a_file_without_a_name_is_called_by_its_id() {
    let file = UploadedFile {
        name: String::new(),
        ..uploaded()
    };
    let id = FILE.to_string();
    let stored = json!({ "fileId": id, "name": id, "fileType": "text/plain", "size": 5 });
    assert_eq!(file.stored(), stored);
}

#[test]
fn a_list_of_files_has_room_for_ten_and_for_fifty_megabytes() {
    let eleven: Vec<Value> = (0..11).map(|_| file_of(1)).collect();
    assert_eq!(files_with_room(eleven.clone()), eleven[..10]);

    let sizes = [10, 10, 10, 10, 9, 2, 1];
    let files: Vec<Value> = sizes.map(|size| file_of(size * MEGABYTE)).to_vec();
    let kept: Vec<Value> = [&files[..5], &files[6..]].concat();
    assert_eq!(files_with_room(files), kept);

    assert_eq!(in_megabytes(50 * MEGABYTE), "50 MB");
    assert_eq!(in_megabytes(50 * MEGABYTE + 1), "50.1 MB");
    assert_eq!(in_megabytes(60 * MEGABYTE + MEGABYTE / 2), "60.5 MB");
}

#[test]
fn a_record_lets_go_of_the_files_that_no_field_of_it_holds_any_more() {
    let file = |id: u128| json!({ "fileId": Uuid::from_u128(id).to_string(), "name": "a.txt" });
    let before = json!({ "Contract": file(1), "Photos": [file(2), file(3)], "Notes": "none" });
    // One moved to another field is kept.
    let after = json!({ "Contract": file(3), "Photos": [], "Notes": "none" });
    let gone = HashSet::from([Uuid::from_u128(1), Uuid::from_u128(2)]);
    assert_eq!(files_let_go(Some(&before), Some(&after)), gone);
    assert_eq!(files_let_go(Some(&before), Some(&before)), HashSet::new());
    assert_eq!(files_let_go(None, Some(&after)), HashSet::new());
    let all: HashSet<Uuid> = (1..=3).map(Uuid::from_u128).collect();
    assert_eq!(files_let_go(Some(&before), Some(&Value::Null)), all);
    assert_eq!(files_let_go(Some(&before), None), all);
}
