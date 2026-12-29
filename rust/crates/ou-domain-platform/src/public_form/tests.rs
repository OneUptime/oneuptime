use super::builder::{
    format_branding_image, keep_offered_choices, normalize_field_type, read_form_fields,
};
use super::submission::{
    answer_uuids, build_submission_answers_array, collect_stored_file_ids, extract_uuid_value,
    format_answer_display_value, merge_uuids, option_label, pg_load_record_options,
    sort_form_answers, target_setting_bool, target_setting_string, target_setting_uuid,
    target_setting_uuids,
};
use super::validation::{
    clean_answer, clean_multi_line_answer, clean_scalar_answer, clean_single_line_answer,
    find_option, is_form_field_visible, is_value_empty, is_whole_email_address,
    parse_datetime_answer, validate_form_submission,
};
use super::*;
use crate::pg_store::PgPlatformStore;
use crate::state::{
    FormRecord, InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState,
};
use crate::PlatformError;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_incident_hooks, IncidentsHookDeps,
};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

fn hooked_form_service(pool: &PgPool) -> Result<PgService, PlatformError> {
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )
    .map_err(|e| PlatformError::Internal(e.to_string()))?;
    register_incident_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )
    .map_err(|e| PlatformError::Internal(e.to_string()))?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// Validates target-specific rules and creates the target record (`Incident`,
/// `ScheduledMaintenance`, or `Alert`), its internal note, and the `FormSubmission`
/// row through the hooked `PgService` (or prepares an in-memory record ID when `pool` is `None`).
///
/// The answers to file questions name files that are stored already
/// (`store_submission_files`).
async fn create_form_target_and_submission(
    pool: Option<&PgPool>,
    form: &FormRecord,
    built: &BuiltPublicForm,
    answers: &Map<String, Value>,
    sorted: &SortedFormAnswers,
    template_name: Option<&str>,
    status_page_id: Option<&str>,
) -> Result<CreatedFormSubmission, PlatformError> {
    let service = match pool {
        Some(pg_pool) => Some(hooked_form_service(pg_pool)?),
        None => None,
    };
    create_form_target_and_submission_with_service(
        pool,
        service.as_ref(),
        FormTargetSubmissionInput {
            form,
            built,
            answers,
            sorted,
            template_name,
            status_page_id,
        },
    )
    .await
}

fn field(id: &str, label: &str, field_type: &str, is_required: bool) -> PublicFormField {
    PublicFormField {
        id: id.into(),
        label: label.into(),
        field_type: field_type.into(),
        is_required,
        help_text: None,
        options: None,
        max_length: None,
        is_file_field: matches!(field_type, "File" | "MultipleFiles"),
        default_value: None,
        is_hidden: false,
        visible_when: None,
    }
}

#[test]
fn cleaning_email_visibility_and_option_helpers_cover_all_branches() {
    assert_eq!(clean_single_line_answer("  hi\t\n  world\r\n "), "hi world");
    assert_eq!(
        clean_multi_line_answer("   \nline1\0\nline2   "),
        "line1\nline2"
    );
    assert_eq!(clean_multi_line_answer("line1\nline2  "), "line1\nline2");
    assert_eq!(clean_multi_line_answer("single\0  "), "single");
    assert_eq!(clean_scalar_answer("  val\0 "), "val");

    assert!(is_whole_email_address("alice+ops@sub.example.com"));
    for bad in [
        "",
        "has space@example.com",
        "no-at-sign",
        "@example.com",
        "a@b@c.com",
        ".lead@example.com",
        "trail.@example.com",
        "a..b@example.com",
        "bad,char@example.com",
        "user@localhost",
        "user@-bad.com",
        "user@bad-.com",
        "user@ex_ample.com",
    ] {
        assert!(
            !is_whole_email_address(bad),
            "expected invalid email: {bad}"
        );
    }
    assert!(!is_whole_email_address(&format!(
        "{}@example.com",
        "a".repeat(250)
    )));

    assert!(is_value_empty(&Value::Null));
    assert!(is_value_empty(&json!("   ")));
    assert!(is_value_empty(&json!([])));
    assert!(!is_value_empty(&json!(false)));

    let bool_f = field("b", "Ack", "Boolean", true);
    assert_eq!(clean_answer(&bool_f, &json!("true")), json!(true));
    assert_eq!(clean_answer(&bool_f, &json!("false")), json!(false));
    assert_eq!(clean_answer(&bool_f, &json!("maybe")), json!("maybe"));

    let ms_f = field("ms", "Tags", "MultiSelectDropdown", false);
    assert_eq!(clean_answer(&ms_f, &json!("   ")), json!([]));
    assert_eq!(clean_answer(&ms_f, &json!("a")), json!(["a"]));
    assert_eq!(
        clean_answer(&ms_f, &json!([" a ", "", "a", "b", 42])),
        json!(["a", "b", 42])
    );

    let uid = Uuid::new_v4();
    let mut dd_f = field("dd", "Severity", "Dropdown", true);
    dd_f.options = Some(vec![
        PublicFormFieldOption {
            value: uid.to_string(),
            label: "High".into(),
            color: Some("#ef4444".into()),
        },
        PublicFormFieldOption {
            value: "42".into(),
            label: "".into(),
            color: None,
        },
    ]);
    assert!(find_option(&dd_f, &json!(uid.to_string().to_uppercase())).is_some());
    assert!(find_option(&dd_f, &json!(42)).is_some());
    assert!(find_option(&dd_f, &json!(true)).is_none());
    assert!(find_option(&dd_f, &json!("unknown")).is_none());

    // Visibility conditions across equals, not-equals, is-not-empty, is-empty, unknown, arrays, bools, numbers, objects, nulls
    let mut ans = Map::new();
    ans.insert("kind".into(), json!("outage"));
    ans.insert("flag".into(), json!(true));
    ans.insert("num".into(), json!(7));
    ans.insert("tags".into(), json!(["api", "db"]));
    ans.insert("obj".into(), json!({"a": 1}));
    ans.insert("nil".into(), Value::Null);

    for (fid, op, val, expected) in [
        ("kind", "equals", Some("outage"), true),
        ("kind", "not-equals", Some("other"), true),
        ("tags", "equals", Some("db"), true),
        ("tags", "not-equals", Some("db"), false),
        ("flag", "is-not-empty", None, true),
        ("num", "equals", Some("7"), true),
        ("obj", "is-empty", None, false),
        ("obj", "is-not-empty", None, true),
        ("nil", "is-empty", None, true),
        ("tags", "is-not-empty", None, true),
        ("kind", "unknown-op", None, true),
    ] {
        let mut f = field("x", "X", "Text", false);
        f.visible_when = Some(FormFieldVisibilityCondition {
            field_id: fid.into(),
            operator: op.into(),
            value: val.map(str::to_string),
        });
        assert_eq!(is_form_field_visible(&f, &ans), expected, "{fid} {op}");
    }
}

#[test]
fn validate_form_submission_validates_every_field_type_and_file_limit() -> Result<(), String> {
    let mut title = field("title", "Title", "Text", true);
    title.max_length = Some(10);
    let email = field("email", "Email", "Email", true);
    let ack = field("ack", "Confirm", "Boolean", true);
    let mut sev = field("sev", "Severity", "Dropdown", true);
    sev.options = Some(vec![PublicFormFieldOption {
        value: "p1".into(),
        label: "P1".into(),
        color: None,
    }]);
    let mut tags = field("tags", "Tags", "MultiSelectDropdown", false);
    tags.options = Some(vec![
        PublicFormFieldOption {
            value: "a".into(),
            label: "A".into(),
            color: None,
        },
        PublicFormFieldOption {
            value: "b".into(),
            label: "B".into(),
            color: None,
        },
    ]);
    let count = field("count", "Count", "Number", false);
    let day = field("day", "Day", "Date", false);
    let at = field("at", "At", "DateTime", false);
    let mut hidden_cond = field("cond", "Hidden", "Text", true);
    hidden_cond.visible_when = Some(FormFieldVisibilityCondition {
        field_id: "sev".into(),
        operator: "equals".into(),
        value: Some("never".into()),
    });
    let file_one = field("f1", "Attachment", "File", false);
    let file_many = field("f2", "Logs", "MultipleFiles", false);
    let fields = vec![
        title,
        email,
        ack,
        sev,
        tags,
        count,
        day,
        at,
        hidden_cond,
        file_one,
        file_many,
    ];

    let sample_b64 = BASE64_STANDARD.encode(b"hello log");
    let ok = validate_form_submission(
        &fields,
        &json!({
            "answers": {
                "title": "Short",
                "email": "USER@Example.COM",
                "ack": "true",
                "sev": "p1",
                "tags": ["a", "a", "b"],
                "count": "42.5",
                "day": "2026-06-01",
                "at": "2026-06-01T10:30",
                "f1": { "name": "trace.txt", "fileType": "text/plain", "data": sample_b64 },
                "f2": [{ "name": "a.json", "fileType": "application/json", "data": BASE64_STANDARD.encode(b"[1]") }]
            }
        }),
    )?;
    assert_eq!(ok.get("email"), Some(&json!("user@example.com")));
    assert_eq!(ok.get("ack"), Some(&json!(true)));
    assert_eq!(ok.get("tags"), Some(&json!(["a", "b"])));
    assert!(!ok.contains_key("cond"));

    // Non-object root & non-object answers
    assert!(validate_form_submission(&fields, &json!("bad")).is_err());
    assert!(validate_form_submission(&fields, &json!({ "answers": "bad" })).is_err());

    // Error paths across every type: object/array mismatch, too long, invalid email, unchecked required bool,
    // invalid bool, invalid dropdown/multiselect, nested array/too many choices, invalid number/date/datetime, unknown type
    let err1 = validate_form_submission(
        &fields,
        &json!({
            "answers": {
                "title": "way too long title",
                "email": "not-an-email",
                "ack": false,
                "sev": "nope",
                "tags": { "bad": 1 },
                "count": "nan-str",
                "day": "not-a-date",
                "at": "not-a-dt"
            }
        }),
    )
    .err()
    .ok_or("expected validation errors")?;
    assert!(err1.contains("more than 10 characters"), "{err1}");
    assert!(err1.contains("not a valid email"), "{err1}");
    assert!(err1.contains("must be checked"), "{err1}");
    assert!(err1.contains("one of the options"), "{err1}");
    assert!(err1.contains("not an object"), "{err1}");
    for refused in [
        r#""Count" holds a number, but was sent "nan-str"."#,
        r#""Day" holds a date, but was sent "not-a-date"."#,
        r#""At" holds a date and time, but was sent "not-a-dt"."#,
    ] {
        assert!(err1.contains(refused), "{refused} is not in {err1}");
    }

    let err2 = validate_form_submission(
        &fields,
        &json!({
            "answers": {
                "title": ["list"],
                "email": { "x": 1 },
                "ack": "not-bool",
                "sev": "p1",
                "tags": [["nested"]],
                "count": true,
                "day": 123,
                "at": 123
            }
        }),
    )
    .err()
    .ok_or("expected type errors")?;
    assert!(err2.contains("not a list"), "{err2}");
    assert!(err2.contains("not an object"), "{err2}");
    assert!(err2.contains("checked or unchecked"), "{err2}");
    assert!(err2.contains("lists or objects within it"), "{err2}");

    // MultiSelect too many choices & unknown choice; required missing bool & file
    let too_many: Vec<Value> = (0..55).map(|i| json!(format!("v{i}"))).collect();
    let err3 = validate_form_submission(
        &fields,
        &json!({
            "answers": {
                "title": 123,
                "email": "a@b.com",
                "sev": "p1",
                "tags": too_many
            }
        }),
    )
    .err()
    .ok_or("expected errors")?;
    assert!(err3.contains("must be text"), "{err3}");
    assert!(err3.contains("more than 50 choices"), "{err3}");
    assert!(err3.contains("must be checked"), "{err3}");

    // File validation errors: array on single file, too many files on MultipleFiles, non-object,
    // missing name/fileType/data, bad MIME, invalid base64, empty decoded file, >10MB file, >10 total files
    let req_file = field("rf", "ReqFile", "File", true);
    let err_rf = validate_form_submission(&[req_file], &json!({ "answers": {} }))
        .err()
        .ok_or("req file")?;
    assert!(err_rf.contains("ReqFile is required"));

    for (ans_val, expected_sub) in [
        (
            json!({ "f1": [{ "name": "a.txt", "fileType": "text/plain", "data": sample_b64 }] }),
            "takes one file",
        ),
        (json!({ "f1": "str" }), "with its name"),
        (
            json!({ "f1": { "name": "", "fileType": "text/plain", "data": sample_b64 } }),
            "with its name",
        ),
        (
            json!({ "f1": { "name": "a.txt", "data": sample_b64 } }),
            "with its name",
        ),
        (
            json!({ "f1": { "name": "a.txt", "fileType": "text/plain" } }),
            "with its name",
        ),
        (
            json!({ "f1": { "name": "a.exe", "fileType": "application/x-msdownload", "data": sample_b64 } }),
            "PDF, Office",
        ),
        (
            json!({ "f1": { "name": "a.txt", "fileType": "text/plain", "data": "!!!not-b64!!!" } }),
            "with its name",
        ),
        (
            json!({ "f1": { "name": "a.txt", "fileType": "text/plain", "data": "" } }),
            "is empty",
        ),
        (
            json!({ "f2": vec![
                json!({ "name": "a.txt", "fileType": "text/plain", "data": sample_b64 });
                11
            ] }),
            "Logs takes at most 10 files.",
        ),
    ] {
        let mut base = json!({
            "title": "Ok",
            "email": "a@b.com",
            "ack": true,
            "sev": "p1"
        });
        if let (Some(bm), Some(am)) = (base.as_object_mut(), ans_val.as_object()) {
            for (k, v) in am {
                bm.insert(k.clone(), v.clone());
            }
        }
        let err = validate_form_submission(&fields, &json!({ "answers": base }))
            .err()
            .ok_or_else(|| format!("expected file error containing {expected_sub}"))?;
        assert!(err.contains(expected_sub), "got: {err}");
    }

    // More than 10 total files across three MultipleFiles fields
    let multi_fields = vec![
        field("m1", "M1", "MultipleFiles", false),
        field("m2", "M2", "MultipleFiles", false),
        field("m3", "M3", "MultipleFiles", false),
    ];
    let four_files: Vec<Value> = (0..4)
        .map(|i| json!({ "name": format!("f{i}.txt"), "fileType": "text/plain", "data": sample_b64 }))
        .collect();
    let err_max_total = validate_form_submission(
        &multi_fields,
        &json!({ "answers": { "m1": four_files, "m2": four_files, "m3": four_files } }),
    )
    .err()
    .ok_or("expected 10-file cap")?;
    assert!(err_max_total.contains("at most 10 files"));

    // parse_datetime_answer formats
    for valid_dt in [
        "2026-06-01T12:00:00Z",
        "2026-06-01T12:00:00.123",
        "2026-06-01T12:00:00",
        "2026-06-01T12:00",
        "2026-06-01 12:00:00",
        "2026-06-01 12:00",
    ] {
        assert!(parse_datetime_answer(valid_dt).is_some(), "{valid_dt}");
    }
    assert!(parse_datetime_answer("nope").is_none());
    Ok(())
}

#[test]
fn submission_formatting_sorting_note_and_setting_helpers_cover_all_branches() {
    let mut dd = field("dd", "Env", "Dropdown", false);
    dd.options = Some(vec![
        PublicFormFieldOption {
            value: "prod".into(),
            label: "Production".into(),
            color: None,
        },
        PublicFormFieldOption {
            value: "raw".into(),
            label: "".into(),
            color: None,
        },
    ]);
    assert_eq!(option_label(&dd, &json!("prod")), "Production");
    assert_eq!(option_label(&dd, &json!("raw")), "raw");
    assert_eq!(option_label(&dd, &json!("other")), "other");
    assert_eq!(option_label(&dd, &Value::Null), "");
    assert_eq!(option_label(&dd, &json!(12)), "12");

    let bf = field("b", "Ack", "Boolean", false);
    assert_eq!(format_answer_display_value(&bf, &json!(true)), "Yes");
    assert_eq!(format_answer_display_value(&bf, &json!(false)), "No");
    assert_eq!(
        format_answer_display_value(&dd, &json!("prod")),
        "Production"
    );

    let mut ms = field("ms", "Envs", "MultiSelectDropdown", false);
    ms.options = dd.options.clone();
    assert_eq!(
        format_answer_display_value(&ms, &json!(["prod", "raw"])),
        "Production, raw"
    );
    assert_eq!(
        format_answer_display_value(&ms, &json!("prod")),
        "Production"
    );

    let ff = field("f", "Files", "MultipleFiles", false);
    assert_eq!(
        format_answer_display_value(&ff, &json!([{"name": "a.log"}, {"name": "b.log"}])),
        "a.log, b.log"
    );
    assert_eq!(
        format_answer_display_value(&ff, &json!({"name": "single.log"})),
        "single.log"
    );
    let tf = field("t", "Text", "Text", false);
    assert_eq!(format_answer_display_value(&tf, &Value::Null), "");
    assert_eq!(format_answer_display_value(&tf, &json!(99)), "99");

    // build_submission_answers_array & collect_stored_file_ids & sort_form_answers
    let fid1 = Uuid::new_v4();
    let fid2 = Uuid::new_v4();
    let mut collected = Vec::new();
    collect_stored_file_ids(
        &json!([{"fileId": fid1.to_string()}, {"fileId": fid1.to_string()}, {"fileId": fid2.to_string()}]),
        &mut collected,
    );
    assert_eq!(collected, vec![fid1, fid2]);

    let mut ans = Map::new();
    ans.insert("t".into(), json!("API down"));
    ans.insert("cf".into(), json!("us-east-1"));
    ans.insert("name".into(), json!("Alice"));
    ans.insert("email".into(), json!("ALICE@ACME.TEST"));
    ans.insert("q_md".into(), json!("**Steps**\n1. Click"));
    ans.insert(
        "q_file".into(),
        json!({"fileId": fid1.to_string(), "name": "log.txt"}),
    );
    let built = BuiltPublicForm {
        public_json: json!({}),
        public_fields: vec![tf.clone()],
        all_fields: vec![
            tf.clone(),
            field("cf", "Region", "Text", false),
            field("name", "Name", "Text", false),
            field("email", "Email", "Email", false),
            field("q_md", "Repro", "Markdown", false),
            field("q_file", "Attachment", "File", false),
        ],
        locked_field_ids: HashSet::new(),
        bindings: HashMap::from([
            (
                "t".into(),
                FormFieldBinding::TargetField {
                    label: "Title".into(),
                    definition: &INCIDENT_TARGET_FIELDS[0],
                },
            ),
            (
                "cf".into(),
                FormFieldBinding::TargetCustomField {
                    label: "Region".into(),
                    custom_field_name: "region".into(),
                    custom_field_type: "Text".into(),
                },
            ),
            (
                "name".into(),
                FormFieldBinding::Submitter {
                    label: "Name".into(),
                    submitter_field: FormSubmitterField::Name,
                },
            ),
            (
                "email".into(),
                FormFieldBinding::Submitter {
                    label: "Email".into(),
                    submitter_field: FormSubmitterField::Email,
                },
            ),
            (
                "q_md".into(),
                FormFieldBinding::Question {
                    label: "Repro".into(),
                    field_type: "Markdown".into(),
                },
            ),
            (
                "q_file".into(),
                FormFieldBinding::Question {
                    label: "Attachment".into(),
                    field_type: "File".into(),
                },
            ),
        ]),
        stored_templates: Vec::new(),
        public_templates: Vec::new(),
    };
    let arr = build_submission_answers_array(&built.all_fields, &ans);
    assert_eq!(arr.len(), 6);
    let sorted = sort_form_answers(&built, &ans);
    assert_eq!(sorted.target_fields.get("title"), Some(&json!("API down")));
    assert_eq!(
        sorted.custom_fields.get("region"),
        Some(&json!("us-east-1"))
    );
    assert_eq!(sorted.submitter_name.as_deref(), Some("Alice"));
    assert_eq!(sorted.submitter_email.as_deref(), Some("alice@acme.test"));
    assert_eq!(sorted.note_attachment_file_ids, vec![fid1]);
    assert_eq!(sorted.note_questions.len(), 2);

    // build_form_submission_note combinations
    let full_note = build_form_submission_note(
        "Outage Intake",
        Some("Alice"),
        Some("alice@acme.test"),
        Some("Major Outage"),
        &[
            FormNoteAnswer {
                label: "Repro".into(),
                display_value: "**Steps**".into(),
                format: FormNoteAnswerFormat::Markdown,
            },
            FormNoteAnswer {
                label: String::new(),
                display_value: "Plain".into(),
                format: FormNoteAnswerFormat::SingleLine,
            },
        ],
    );
    assert!(full_note.contains("the form **Outage Intake** by Alice (<alice@acme.test>)."));
    assert!(full_note.contains("Started from the template **Major Outage**."));
    assert!(full_note.contains("**Repro**\n\n**Steps**"));
    assert!(full_note.contains("**Question**  \nPlain"));

    let by_name = build_form_submission_note("", Some("Bob"), None, None, &[]);
    assert_eq!(by_name, "Submitted through a form by Bob.");
    let by_email = build_form_submission_note("F", None, Some("not-email"), None, &[]);
    assert_eq!(by_email, "Submitted through the form **F** by not-email.");
    let anon = build_form_submission_note("F", None, None, None, &[]);
    assert_eq!(anon, "Submitted anonymously through the form **F**.");

    // Target setting & UUID helpers
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    let settings = json!({
        "title": " Default ",
        "single": { "_type": "ObjectID", "value": u1.to_string() },
        "many": [u1.to_string(), { "_type": "ObjectID", "value": u2.to_string() }, u1.to_string()],
        "flag": true
    });
    assert_eq!(
        target_setting_string(Some(&settings), "title").as_deref(),
        Some("Default")
    );
    assert_eq!(target_setting_uuid(Some(&settings), "single"), Some(u1));
    assert_eq!(target_setting_uuids(Some(&settings), "many"), vec![u1, u2]);
    assert!(target_setting_bool(Some(&settings), "flag"));
    assert_eq!(
        extract_uuid_value(&json!({"_type": "Other", "value": u1.to_string()})),
        None
    );
    assert_eq!(answer_uuids(Some(&json!(u1.to_string()))), vec![u1]);
    assert_eq!(
        answer_uuids(Some(&json!([
            u1.to_string(),
            u2.to_string(),
            u1.to_string()
        ]))),
        vec![u1, u2]
    );
    assert_eq!(merge_uuids(vec![u1], vec![u1, u2]), vec![u1, u2]);
}

/// A platform on `pool`'s database.
fn pg_state(pool: &PgPool) -> PlatformDomainState {
    let config = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    PlatformDomainState::with_components(
        config,
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    )
}

#[tokio::test]
async fn live_pg_a_submission_keeps_what_was_stored_of_its_files_and_can_take_them_away(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Files Co', $2)"#,
    )
    .bind(project_id)
    .bind(format!("files-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let state = pg_state(&pool);
    let form = FormRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.to_string(),
        share_key: Uuid::new_v4().to_string(),
        ..FormRecord::default()
    };
    let fields = vec![
        field("f1", "Single", "File", false),
        field("f2", "Multi", "MultipleFiles", false),
        field("f3", "Not answered", "MultipleFiles", false),
        field("t", "Text", "Text", false),
    ];
    let file = |name: &str, bytes: &[u8]| json!({ "name": name, "fileType": "text/plain", "data": BASE64_STANDARD.encode(bytes) });
    let answers = Map::from_iter([
        ("f1".to_string(), file("one.txt", b"one")),
        (
            "f2".to_string(),
            json!([file("two.txt", b"two!"), file("three.txt", b"three")]),
        ),
        ("t".to_string(), json!("text")),
    ]);
    let (kept, stored) = store_submission_files(&state, &form, &fields, answers).await?;
    let ids: Vec<Uuid> = stored.iter().map(|file| file.id).collect();
    let metadata = |id: Uuid, name: &str, size: usize| json!({ "fileId": id.to_string(), "name": name, "fileType": "text/plain", "size": size });
    assert_eq!(
        Value::Object(kept),
        json!({
            "f1": metadata(ids[0], "one.txt", 3),
            "f2": [metadata(ids[1], "two.txt", 4), metadata(ids[2], "three.txt", 5)],
            "t": "text",
        })
    );

    let rows: Vec<(Uuid, String, Vec<u8>, bool, String)> = sqlx::query_as(
        r#"SELECT "_id", "name", "file", NOT "isPublic" AND "createdByUserId" IS NULL,
                  COALESCE("imageAccessToken", '')
           FROM "File" WHERE "projectId" = $1 ORDER BY octet_length("file")"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    let expected = [
        (ids[0], "one.txt", &b"one"[..]),
        (ids[1], "two.txt", b"two!"),
        (ids[2], "three.txt", b"three"),
    ];
    assert_eq!(rows.len(), expected.len());
    for ((id, name, bytes, is_nobodys, token), (stored_id, stored_name, sent)) in
        rows.into_iter().zip(expected)
    {
        assert_eq!(
            (id, name.as_str(), &bytes[..]),
            (stored_id, stored_name, sent)
        );
        assert!(is_nobodys, "a private file that nobody uploaded");
        assert!(token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()));
    }

    delete_stored_form_files(&state, &form, &stored[..2]).await;
    let left: Vec<Uuid> = sqlx::query_scalar(r#"SELECT "_id" FROM "File" WHERE "projectId" = $1"#)
        .bind(project_id)
        .fetch_all(&pool)
        .await?;
    assert_eq!(left, vec![ids[2]]);
    Ok(())
}

#[tokio::test]
async fn live_pg_create_incident_maintenance_and_alert_targets_with_template_and_relations(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let monitor_status_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let status_page_id = Uuid::new_v4();
    let host_id = Uuid::new_v4();
    let k8s_id = Uuid::new_v4();
    let docker_id = Uuid::new_v4();
    let podman_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_tpl_id = Uuid::new_v4();
    let sm_state_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let alert_state_id = Uuid::new_v4();
    let form_inc_id = Uuid::new_v4();
    let form_sm_id = Uuid::new_v4();
    let form_alert_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project"
             ("_id", "version", "name", "slug",
              "incidentNumberPrefix", "incidentNumbersStartAt",
              "scheduledMaintenanceNumberPrefix", "scheduledMaintenanceNumbersStartAt",
              "alertNumberPrefix", "alertNumbersStartAt")
           VALUES ($1, 1, 'Targets Co', $2, 'INC-', 10, 'MAINT-', 20, 'ALT-', 30)"#,
    )
    .bind(project_id)
    .bind(format!("tgt-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Owner', 'owner@tgt.test', $2)"#,
    )
    .bind(user_id)
    .bind(format!("u-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'SRE', 'sre')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'Tier1', 'tier1', '#ef4444')"#,
    )
    .bind(label_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Degraded', 'degraded', '#f59e0b', 2)"#,
    )
    .bind(monitor_status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'API', 'api', 'Website', $3)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(monitor_status_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes")
           VALUES ($1, 1, $2, 'Primary', 'primary', FALSE, 0)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Public', 'public')"#,
    )
    .bind(status_page_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
           VALUES ($1, 1, $2, 'web-01', 'web-01', 'host-web-01')"#,
    )
    .bind(host_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'prod-k8s', 'prod-k8s', 'k8s-prod')"#,
    )
    .bind(k8s_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DockerHost" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
           VALUES ($1, 1, $2, 'docker-01', 'docker-01', 'dock-01')"#,
    )
    .bind(docker_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "PodmanHost" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
           VALUES ($1, 1, $2, 'podman-01', 'podman-01', 'pod-01')"#,
    )
    .bind(podman_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Payments', 'payments')"#,
    )
    .bind(service_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'SEV1', 'sev1', '#ef4444', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "order")
           VALUES ($1, 1, $2, 'Declared', 'declared', '#ef4444', TRUE, 1)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentTemplate"
             ("_id", "version", "projectId", "templateName", "templateDescription", "title", "slug",
              "description", "incidentSeverityId", "initialIncidentStateId", "changeMonitorStatusToId",
              "isScopedToStatusPages", "customFields")
           VALUES ($1, 1, $2, 'Outage Tpl', 'Template desc', 'Default Tpl Title', 'outage-tpl',
                   'Tpl default description', $3, $4, $5, TRUE, $6)"#,
    )
    .bind(inc_tpl_id)
    .bind(project_id)
    .bind(inc_sev_id)
    .bind(inc_state_id)
    .bind(monitor_status_id)
    .bind(json!({ "region": "us-east", "overrideMe": "old" }))
    .execute(&pool)
    .await?;

    // Wire ALL 11 IncidentTemplate relation tables!
    sqlx::query(
        r#"INSERT INTO "IncidentTemplateLabel" ("incidentTemplateId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(inc_tpl_id)
    .bind(label_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentTemplateMonitor" ("incidentTemplateId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_tpl_id).bind(monitor_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentTemplateOnCallDutyPolicy" ("incidentTemplateId", "onCallDutyPolicyId") VALUES ($1, $2)"#)
        .bind(inc_tpl_id).bind(policy_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentTemplateStatusPage" ("incidentTemplateId", "statusPageId") VALUES ($1, $2)"#)
        .bind(inc_tpl_id).bind(status_page_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentTemplateHost" ("incidentTemplateId", "hostId") VALUES ($1, $2)"#,
    )
    .bind(inc_tpl_id)
    .bind(host_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentTemplateKubernetesCluster" ("incidentTemplateId", "kubernetesClusterId") VALUES ($1, $2)"#)
        .bind(inc_tpl_id).bind(k8s_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentTemplateDockerHost" ("incidentTemplateId", "dockerHostId") VALUES ($1, $2)"#)
        .bind(inc_tpl_id).bind(docker_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentTemplatePodmanHost" ("incidentTemplateId", "podmanHostId") VALUES ($1, $2)"#)
        .bind(inc_tpl_id).bind(podman_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentTemplateService" ("incidentTemplateId", "serviceId") VALUES ($1, $2)"#)
        .bind(inc_tpl_id).bind(service_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentTemplateOwnerUser" ("_id", "version", "projectId", "incidentTemplateId", "userId") VALUES ($1, 1, $2, $3, $4)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(inc_tpl_id).bind(user_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentTemplateOwnerTeam" ("_id", "version", "projectId", "incidentTemplateId", "teamId") VALUES ($1, 1, $2, $3, $4)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(inc_tpl_id).bind(team_id).execute(&pool).await?;

    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "isScheduledState", "order")
           VALUES ($1, 1, $2, 'Scheduled', 'scheduled', '#3b82f6', TRUE, 1)"#,
    )
    .bind(sm_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ef4444', 1)"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "isCreatedState", "order")
           VALUES ($1, 1, $2, 'Triggered', '#ef4444', TRUE, 1)"#,
    )
    .bind(alert_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let inc_share_key = Uuid::new_v4();
    let sm_share_key = Uuid::new_v4();
    let alert_share_key = Uuid::new_v4();
    for (fid, name, key, tt) in [
        (form_inc_id, "Incident Form", inc_share_key, "Incident"),
        (
            form_sm_id,
            "Maintenance Form",
            sm_share_key,
            "ScheduledMaintenance",
        ),
        (form_alert_id, "Alert Form", alert_share_key, "Alert"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Form" ("_id", "version", "projectId", "name", "shareKey", "targetType", "isEnabled")
               VALUES ($1, 1, $2, $3, $4, $5, TRUE)"#,
        )
        .bind(fid)
        .bind(project_id)
        .bind(name)
        .bind(key)
        .bind(tt)
        .execute(&pool)
        .await?;
    }

    let inc_cf_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentCustomField" ("_id", "version", "projectId", "name", "customFieldType")
           VALUES ($1, 1, $2, 'overrideMe', 'Text')"#,
    )
    .bind(inc_cf_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let state = pg_state(&pool);
    let b64 = BASE64_STANDARD.encode(b"evidence");

    // 1. Incident creation via template defaults + file attachment + customFields override
    let inc_fields = vec![
        json!({
            "id": "f_title",
            "source": "TargetField",
            "label": "Title",
            "targetField": "title",
            "isRequired": true
        }),
        json!({
            "id": "f_cf",
            "source": "TargetCustomField",
            "label": "Override",
            "customFieldId": inc_cf_id.to_string(),
            "isRequired": false
        }),
        json!({
            "id": "f_file",
            "source": "Question",
            "label": "Log",
            "type": "File",
            "isRequired": false
        }),
    ];
    let inc_form = FormRecord {
        id: form_inc_id.to_string(),
        project_id: project_id.to_string(),
        share_key: inc_share_key.to_string(),
        title: "Incident Form".into(),
        target_type: "Incident".into(),
        is_enabled: true,
        enable_follow_ups: false,
        fields: inc_fields,
        target_settings: Some(json!({
            "incidentTemplateId": inc_tpl_id.to_string(),
            "ownerUserIds": [user_id.to_string()],
            "ownerTeamIds": [team_id.to_string()]
        })),
        ..FormRecord::default()
    };
    let inc_inputs = pg_load_form_build_inputs(Some(&pool), &inc_form, None).await?;
    let inc_built = build_public_form(&inc_form, &inc_inputs, false);
    let mut inc_answers = Map::new();
    inc_answers.insert("f_title".into(), json!("API Outage"));
    inc_answers.insert("f_cf".into(), json!("new-val"));
    inc_answers.insert(
        "f_file".into(),
        json!({ "name": "trace.txt", "fileType": "text/plain", "data": b64 }),
    );
    let (inc_answers, _) =
        store_submission_files(&state, &inc_form, &inc_built.all_fields, inc_answers).await?;
    let inc_sorted = sort_form_answers(&inc_built, &inc_answers);
    let created_inc = create_form_target_and_submission(
        Some(&pool),
        &inc_form,
        &inc_built,
        &inc_answers,
        &inc_sorted,
        Some("Outage Tpl"),
        Some(&status_page_id.to_string()),
    )
    .await?;
    assert_eq!(created_inc.reference.as_deref(), Some("INC-10"));
    assert_eq!(created_inc.title, "API Outage");
    let inc_uuid = Uuid::parse_str(&created_inc.record_id)?;
    for rel_table in [
        "IncidentLabel",
        "IncidentMonitor",
        "IncidentOnCallDutyPolicy",
        "IncidentStatusPage",
        "IncidentHost",
        "IncidentKubernetesCluster",
        "IncidentDockerHost",
        "IncidentPodmanHost",
        "IncidentService",
        "IncidentOwnerUser",
        "IncidentOwnerTeam",
        "IncidentInternalNote",
    ] {
        let sql = format!(r#"SELECT COUNT(*) FROM "{rel_table}" WHERE "incidentId" = $1"#);
        let cnt: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(inc_uuid)
            .fetch_one(&pool)
            .await?;
        assert!(cnt >= 1, "expected row in {rel_table}");
    }

    // 2. Scheduled Maintenance creation with monitors, status pages, labels, owners, file attachment!
    let sm_fields = vec![
        json!({
            "id": "s_title",
            "source": "TargetField",
            "label": "Title",
            "targetField": "title",
            "isRequired": true
        }),
        json!({
            "id": "s_start",
            "source": "TargetField",
            "label": "Starts",
            "targetField": "startsAt",
            "isRequired": true
        }),
        json!({
            "id": "s_end",
            "source": "TargetField",
            "label": "Ends",
            "targetField": "endsAt",
            "isRequired": true
        }),
        json!({
            "id": "s_file",
            "source": "Question",
            "label": "Plan",
            "type": "File",
            "isRequired": false
        }),
    ];
    let sm_form = FormRecord {
        id: form_sm_id.to_string(),
        project_id: project_id.to_string(),
        share_key: sm_share_key.to_string(),
        title: "Maintenance Form".into(),
        target_type: "ScheduledMaintenance".into(),
        is_enabled: true,
        enable_follow_ups: false,
        fields: sm_fields,
        target_settings: Some(json!({
            "isVisibleOnStatusPage": true,
            "notifySubscribers": true,
            "monitorIds": [monitor_id.to_string()],
            "statusPageIds": [status_page_id.to_string()],
            "labelIds": [label_id.to_string()],
            "ownerUserIds": [user_id.to_string()],
            "ownerTeamIds": [team_id.to_string()]
        })),
        ..FormRecord::default()
    };
    let sm_inputs = pg_load_form_build_inputs(Some(&pool), &sm_form, None).await?;
    let sm_built = build_public_form(&sm_form, &sm_inputs, false);
    let mut sm_answers = Map::new();
    sm_answers.insert("s_title".into(), json!("DB Upgrade"));
    sm_answers.insert("s_start".into(), json!("2026-07-01T02:00:00Z"));
    sm_answers.insert("s_end".into(), json!("2026-07-01T04:00:00Z"));
    sm_answers.insert(
        "s_file".into(),
        json!({ "name": "runbook.txt", "fileType": "text/plain", "data": b64 }),
    );
    let (sm_answers, _) =
        store_submission_files(&state, &sm_form, &sm_built.all_fields, sm_answers).await?;
    let sm_sorted = sort_form_answers(&sm_built, &sm_answers);
    let created_sm = create_form_target_and_submission(
        Some(&pool),
        &sm_form,
        &sm_built,
        &sm_answers,
        &sm_sorted,
        None,
        None,
    )
    .await?;
    assert_eq!(created_sm.reference.as_deref(), Some("MAINT-20"));
    let sm_uuid = Uuid::parse_str(&created_sm.record_id)?;

    // 3. Alert creation with severity, monitor, labels, on-call policies, owners, file attachment!
    let alert_fields = vec![
        json!({
            "id": "a_title",
            "source": "TargetField",
            "label": "Title",
            "targetField": "title",
            "isRequired": true
        }),
        json!({
            "id": "a_file",
            "source": "Question",
            "label": "Dump",
            "type": "File",
            "isRequired": false
        }),
    ];
    let alert_form = FormRecord {
        id: form_alert_id.to_string(),
        project_id: project_id.to_string(),
        share_key: alert_share_key.to_string(),
        title: "Alert Form".into(),
        target_type: "Alert".into(),
        is_enabled: true,
        enable_follow_ups: false,
        fields: alert_fields,
        target_settings: Some(json!({
            "alertSeverityId": alert_sev_id.to_string(),
            "monitorId": monitor_id.to_string(),
            "labelIds": [label_id.to_string()],
            "onCallDutyPolicyIds": [policy_id.to_string()],
            "ownerUserIds": [user_id.to_string()],
            "ownerTeamIds": [team_id.to_string()]
        })),
        ..FormRecord::default()
    };
    let alert_inputs = pg_load_form_build_inputs(Some(&pool), &alert_form, None).await?;
    let alert_built = build_public_form(&alert_form, &alert_inputs, false);
    let mut alert_answers = Map::new();
    alert_answers.insert("a_title".into(), json!("Disk Full"));
    alert_answers.insert(
        "a_file".into(),
        json!({ "name": "df.txt", "fileType": "text/plain", "data": b64 }),
    );
    let (alert_answers, _) =
        store_submission_files(&state, &alert_form, &alert_built.all_fields, alert_answers).await?;
    let alert_sorted = sort_form_answers(&alert_built, &alert_answers);
    let created_alert = create_form_target_and_submission(
        Some(&pool),
        &alert_form,
        &alert_built,
        &alert_answers,
        &alert_sorted,
        None,
        None,
    )
    .await?;
    assert_eq!(created_alert.reference.as_deref(), Some("ALT-30"));
    let alert_uuid = Uuid::parse_str(&created_alert.record_id)?;

    // Each record's note holds the file its submission sent, and nothing else.
    for (kind, column, record_id, name) in [
        ("Incident", "incident", inc_uuid, "trace.txt"),
        (
            "ScheduledMaintenance",
            "scheduledMaintenance",
            sm_uuid,
            "runbook.txt",
        ),
        ("Alert", "alert", alert_uuid, "df.txt"),
    ] {
        let sql = format!(
            r#"SELECT f."name" FROM "{kind}InternalNote" n
               JOIN "{kind}InternalNoteFile" a ON a."{column}InternalNoteId" = n."_id"
               JOIN "File" f ON f."_id" = a."fileId"
               WHERE n."{column}Id" = $1"#
        );
        let attached: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(record_id)
            .fetch_all(&pool)
            .await?;
        assert_eq!(attached, vec![name.to_string()], "{kind}");
    }

    // 4. Error branches: missing severity on Incident & Alert
    let mut no_sev_inc = inc_form.clone();
    no_sev_inc.target_settings = None;
    let err_inc = create_form_target_and_submission(
        Some(&pool),
        &no_sev_inc,
        &inc_built,
        &inc_answers,
        &inc_sorted,
        None,
        None,
    )
    .await
    .err()
    .ok_or("expected missing incident severity error")?;
    assert!(err_inc.to_string().contains("severity"));

    let mut no_sev_alert = alert_form.clone();
    no_sev_alert.target_settings = None;
    let err_alert = create_form_target_and_submission(
        Some(&pool),
        &no_sev_alert,
        &alert_built,
        &alert_answers,
        &alert_sorted,
        None,
        None,
    )
    .await
    .err()
    .ok_or("expected missing alert severity error")?;
    assert!(err_alert.to_string().contains("severity"));
    Ok(())
}

#[test]
fn form_builder_field_types_parsing_choices_and_branding_images_work() {
    // 1. normalize_field_type across all aliases
    for (raw, expected) in [
        (Some("LongText"), "LongText"),
        (Some("Long text"), "LongText"),
        (Some("Markdown"), "Markdown"),
        (Some("Number"), "Number"),
        (Some("Dropdown"), "Dropdown"),
        (Some("MultiSelectDropdown"), "MultiSelectDropdown"),
        (Some("Multi-select dropdown"), "MultiSelectDropdown"),
        (Some("Boolean"), "Boolean"),
        (Some("Yes/No"), "Boolean"),
        (Some("Date"), "Date"),
        (Some("DateTime"), "DateTime"),
        (Some("Date and time"), "DateTime"),
        (Some("File"), "File"),
        (Some("MultipleFiles"), "MultipleFiles"),
        (Some("Multiple files"), "MultipleFiles"),
        (Some("Unknown"), "Text"),
        (None, "Text"),
    ] {
        assert_eq!(normalize_field_type(raw), expected);
    }

    // 2. read_form_fields: all sources, visibleWhen valid/invalid, allowedOptionIds, customFieldId, submitterField, isHidden
    let opt_id = Uuid::new_v4();
    let cf_id = Uuid::new_v4();
    let parsed = read_form_fields(&[
        json!("not-an-object"),
        json!({ "id": "bad id!", "source": "Question", "label": "X" }),
        json!({ "id": "bad_src", "source": "Unknown", "label": "X" }),
        json!({ "id": "blank_lbl", "source": "Question", "label": "   " }),
        json!({
            "id": "q1",
            "source": "Question",
            "label": "Impact",
            "helpText": "Describe impact",
            "isHidden": true,
            "isRequired": true,
            "visibleWhen": { "fieldId": "q2", "operator": "equals", "value": "high" }
        }),
        // Duplicate id skipped
        json!({ "id": "q1", "source": "Question", "label": "Dup" }),
        json!({
            "id": "tf1",
            "source": "TargetField",
            "label": "Severity",
            "targetField": "incidentSeverity",
            "allowedOptionIds": [opt_id.to_string(), opt_id.to_string().to_uppercase(), "not-uuid"],
            "visibleWhen": { "fieldId": "q1", "operator": "invalid-op" }
        }),
        json!({
            "id": "cf1",
            "source": "TargetCustomField",
            "label": "Env",
            "customFieldId": cf_id.to_string()
        }),
        json!({
            "id": "sub_email",
            "source": "Submitter",
            "label": "Your email",
            "submitterField": "Email"
        }),
        json!({
            "id": "sub_name",
            "source": "Submitter",
            "label": "Your name",
            "submitterField": "Name"
        }),
    ]);
    assert_eq!(parsed.len(), 5);
    assert!(parsed[0].is_hidden);
    assert!(!parsed[0].is_required);
    assert!(parsed[0].visible_when.is_some());
    assert_eq!(parsed[1].allowed_option_ids.len(), 1);
    assert!(parsed[1].visible_when.is_none());
    assert_eq!(
        parsed[2].custom_field_id.as_deref(),
        Some(cf_id.to_string().as_str())
    );
    assert_eq!(parsed[3].submitter_field, Some(FormSubmitterField::Email));
    assert_eq!(parsed[4].submitter_field, Some(FormSubmitterField::Name));

    // 3. keep_offered_choices filters MultiSelectDropdown to offered options only
    let mut multi = field("ms", "Tags", "MultiSelectDropdown", false);
    multi.options = Some(vec![
        PublicFormFieldOption {
            value: "prod".into(),
            label: "Prod".into(),
            color: None,
        },
        PublicFormFieldOption {
            value: "stage".into(),
            label: "Stage".into(),
            color: None,
        },
    ]);
    assert_eq!(
        keep_offered_choices(&multi, &json!(["prod", "invalid", "stage"])),
        json!(["prod", "stage"])
    );
    assert_eq!(
        keep_offered_choices(&multi, &json!([{"nested": true}])),
        json!([{"nested": true}])
    );
    assert_eq!(
        keep_offered_choices(&multi, &json!("scalar")),
        json!("scalar")
    );
    let text_f = field("t", "T", "Text", false);
    assert_eq!(keep_offered_choices(&text_f, &json!(["a"])), json!(["a"]));

    // 4. format_branding_image
    assert!(format_branding_image(None, &["image/png"], 1024).is_none());
    assert!(format_branding_image(
        Some(&("image/svg+xml".into(), vec![1, 2, 3])),
        &["image/png"],
        1024
    )
    .is_none());
    assert!(
        format_branding_image(Some(&("image/png".into(), vec![])), &["image/png"], 1024).is_none()
    );
    assert!(
        format_branding_image(Some(&("image/png".into(), vec![1; 20])), &["image/png"], 10)
            .is_none()
    );
    let ok_img = format_branding_image(
        Some(&("image/png".into(), vec![0x89, 0x50, 0x4E, 0x47])),
        &["image/png"],
        1024,
    );
    assert!(ok_img.is_some());
}

#[tokio::test]
async fn pg_load_record_options_reads_all_five_sources_filtered_and_unfiltered(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let mon_status_id = Uuid::new_v4();
    let mon_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    let sp_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Opt Test', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("opt-proj-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Sev 1', $3, '#ff0000', 1, NOW(), NOW())"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("sev1-{}", inc_sev_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Crit', $3, '#ff0000', 1, NOW(), NOW())"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .bind(format!("crit-{}", alert_sev_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Op', $3, '#00ff00', 1, true, NOW(), NOW())"#,
    )
    .bind(mon_status_id)
    .bind(project_id)
    .bind(format!("op-{}", mon_status_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Checkout', $3, 'Website', $4, NOW(), NOW())"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(format!("mon-{}", mon_id.simple()))
    .bind(mon_status_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Payments', $3, '#0000ff', NOW(), NOW())"#,
    )
    .bind(label_id)
    .bind(project_id)
    .bind(format!("lbl-{}", label_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Public Page', $3, NOW(), NOW())"#,
    )
    .bind(sp_id)
    .bind(project_id)
    .bind(format!("sp-{}", sp_id.simple()))
    .execute(&pool)
    .await?;

    // Empty filter returns empty immediately.
    assert!(pg_load_record_options(
        &pool,
        project_id,
        FormTargetOptionsSource::Label,
        Some(HashSet::new()),
    )
    .await?
    .is_empty());

    for (src, id, expected_name) in [
        (
            FormTargetOptionsSource::IncidentSeverity,
            inc_sev_id,
            "Sev 1",
        ),
        (FormTargetOptionsSource::AlertSeverity, alert_sev_id, "Crit"),
        (FormTargetOptionsSource::Monitor, mon_id, "Checkout"),
        (FormTargetOptionsSource::Label, label_id, "Payments"),
        (FormTargetOptionsSource::StatusPage, sp_id, "Public Page"),
    ] {
        let all = pg_load_record_options(&pool, project_id, src, None).await?;
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, expected_name);
        let filtered =
            pg_load_record_options(&pool, project_id, src, Some(HashSet::from([id]))).await?;
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, id.to_string());
    }

    // Cleanup
    let _ = sqlx::query(r#"DELETE FROM "StatusPage" WHERE "_id" = $1"#)
        .bind(sp_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "Label" WHERE "_id" = $1"#)
        .bind(label_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "Monitor" WHERE "_id" = $1"#)
        .bind(mon_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "MonitorStatus" WHERE "_id" = $1"#)
        .bind(mon_status_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "AlertSeverity" WHERE "_id" = $1"#)
        .bind(alert_sev_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "IncidentSeverity" WHERE "_id" = $1"#)
        .bind(inc_sev_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    Ok(())
}

#[test]
fn build_public_form_covers_custom_fields_dropdown_defaults_hidden_and_submitter_name() {
    let sev_id = Uuid::new_v4().to_string();
    let cf_choice = Uuid::new_v4().to_string();
    let cf_empty_choice = Uuid::new_v4().to_string();
    let cf_text = Uuid::new_v4().to_string();
    let cf_file = Uuid::new_v4().to_string();
    let form = FormRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        share_key: "sk-builder".into(),
        title: "Builder Coverage".into(),
        target_type: "Incident".into(),
        is_enabled: true,
        fields: vec![
            json!({ "id": "q_empty_choice", "source": "Question", "label": "Empty", "type": "Dropdown", "options": [] }),
            json!({ "id": "q_file", "source": "Question", "label": "Screenshot", "type": "File" }),
            json!({ "id": "tf_missing_key", "source": "TargetField", "label": "Bad" }),
            json!({ "id": "tf_unknown", "source": "TargetField", "label": "Bad2", "targetField": "doesNotExist" }),
            json!({ "id": "tf_sev", "source": "TargetField", "label": "Severity", "targetField": "incidentSeverityId" }),
            json!({ "id": "cf_missing", "source": "TargetCustomField", "label": "Missing" }),
            json!({ "id": "cf_unknown", "source": "TargetCustomField", "label": "Unknown", "customFieldId": "no-such-id" }),
            json!({ "id": "cf_empty_c", "source": "TargetCustomField", "label": "EmptyChoice", "customFieldId": cf_empty_choice }),
            json!({ "id": "cf_choice", "source": "TargetCustomField", "label": "Env", "customFieldId": cf_choice }),
            json!({ "id": "cf_dup", "source": "TargetCustomField", "label": "EnvDup", "customFieldId": cf_choice }),
            json!({ "id": "cf_text", "source": "TargetCustomField", "label": "Notes", "customFieldId": cf_text }),
            json!({ "id": "cf_file", "source": "TargetCustomField", "label": "Attachment", "customFieldId": cf_file }),
            json!({ "id": "sub_name", "source": "Submitter", "label": "Your Name", "submitterField": "Name", "isHidden": true, "isRequired": true }),
        ],
        ..FormRecord::default()
    };

    let mut inputs = FormBuildInputs::default();
    inputs.record_options.insert(
        FormTargetOptionsSource::IncidentSeverity,
        vec![FormRecordOption {
            id: sev_id.clone(),
            name: "SEV1".into(),
            color: Some("#ff0000".into()),
        }],
    );
    inputs
        .default_option_values
        .insert("incidentSeverityId".into(), sev_id.clone());
    inputs.custom_fields = vec![
        FormCustomFieldDef {
            id: cf_choice,
            name: "env".into(),
            custom_field_type: Some("Dropdown".into()),
            dropdown_options: Some("prod,staging".into()),
        },
        FormCustomFieldDef {
            id: cf_empty_choice,
            name: "empty_dd".into(),
            custom_field_type: Some("Dropdown".into()),
            dropdown_options: Some(String::new()),
        },
        FormCustomFieldDef {
            id: cf_text,
            name: "notes".into(),
            custom_field_type: Some("Text".into()),
            dropdown_options: None,
        },
        FormCustomFieldDef {
            id: cf_file,
            name: "attachment".into(),
            custom_field_type: Some("File".into()),
            dropdown_options: None,
        },
    ];

    let built = build_public_form(&form, &inputs, true);
    assert!(built
        .all_fields
        .iter()
        .any(|f| f.id == "q_file" && f.is_file_field));
    assert!(built.all_fields.iter().any(|f| f.id == "tf_sev"
        && f.default_value.as_deref() == Some(sev_id.to_ascii_lowercase().as_str())));
    assert!(built
        .all_fields
        .iter()
        .any(|f| f.id == "cf_choice" && f.options.is_some()));
    assert!(!built.all_fields.iter().any(|f| f.id == "cf_dup"));
    assert!(built
        .all_fields
        .iter()
        .any(|f| f.id == "cf_file" && f.is_file_field));
    assert!(built
        .all_fields
        .iter()
        .any(|f| f.id == "sub_name" && f.is_hidden && !f.is_required));
}
