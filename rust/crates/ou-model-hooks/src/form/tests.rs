use super::hooks::assert_may_set_up_target;
use super::*;
use ou_db_pg::InteractionProps;
use serde_json::{json, Map, Value};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn default_fields_are_valid_for_every_target_type() -> TestResult {
    for target in [
        FormTargetType::Incident,
        FormTargetType::Alert,
        FormTargetType::ScheduledMaintenance,
    ] {
        let fields = get_default_form_fields(target);
        assert_eq!(validate_form_fields(&fields, target), None);
        let arr = fields.as_array().ok_or("default fields array")?;
        let expected_len = match target {
            FormTargetType::ScheduledMaintenance => 6,
            FormTargetType::Incident | FormTargetType::Alert => 4,
        };
        assert_eq!(arr.len(), expected_len);
    }
    Ok(())
}

#[test]
fn duplicate_target_field_and_missing_required_fields_are_refused() {
    let duplicate_titles = json!([
        {
            "id": "title_1",
            "source": "TargetField",
            "targetField": "title",
            "label": "Title",
            "isRequired": true,
        },
        {
            "id": "again",
            "source": "TargetField",
            "targetField": "title",
            "label": "Title",
            "isRequired": true,
        }
    ]);
    let problem = validate_form_fields(&duplicate_titles, FormTargetType::Incident);
    assert!(problem
        .as_deref()
        .is_some_and(|m| m.contains("asks for a field another question already asks")));

    // ScheduledMaintenance requires startsAt and endsAt.
    let missing_dates = json!([
        {
            "id": "title_1",
            "source": "TargetField",
            "targetField": "title",
            "label": "Title",
            "isRequired": true,
        }
    ]);
    let maint_problem = validate_form_fields(&missing_dates, FormTargetType::ScheduledMaintenance);
    assert!(maint_problem
        .as_deref()
        .is_some_and(|m| m.contains("Starts At") && m.contains("Ends At")));
}

#[test]
fn ip_allowlist_and_target_settings_and_templates_validation() {
    assert_eq!(
        validate_form_ip_allowlist(&json!(
            "10.0.0.0/8\n203.0.113.7\n2001:db8::1\n2001:db8::/32\n2001:db8::1/128\n"
        )),
        None
    );
    assert!(validate_form_ip_allowlist(&json!("::ffff:203.0.113.7"))
        .as_deref()
        .is_some_and(|m| m.contains("203.0.113.7")));
    assert!(validate_form_ip_allowlist(&json!("::ffff:203.0.113.0/120"))
        .as_deref()
        .is_some_and(|m| m.contains("203.0.113.0")));
    assert!(validate_form_ip_allowlist(&json!("0.0.0.0/0"))
        .as_deref()
        .is_some_and(|m| m.contains("/0 range")));
    assert!(validate_form_ip_allowlist(&json!("2001:db8::/0"))
        .as_deref()
        .is_some_and(|m| m.contains("/0 range")));
    assert!(validate_form_ip_allowlist(&json!("2001:db8::/129"))
        .as_deref()
        .is_some_and(|m| m.contains("CIDR range")));

    let valid_settings = json!({
        "incidentSeverityId": Uuid::new_v4().to_string(),
        "labelIds": [Uuid::new_v4().to_string()],
        "webhookUrl": "https://example.com/hook",
    });
    assert_eq!(
        validate_form_target_settings(&valid_settings, FormTargetType::Incident),
        None
    );
    assert!(
        validate_form_target_settings(&json!({ "unknownKey": "x" }), FormTargetType::Incident)
            .is_some()
    );
    assert!(validate_form_target_settings(
        &json!({ "webhookUrl": "ftp://example.com" }),
        FormTargetType::Incident
    )
    .is_some());

    let dup_defaults = json!([
        { "id": "tpl_1", "name": "Outage", "isDefault": true, "answers": {} },
        { "id": "tpl_2", "name": "Degraded", "isDefault": true, "answers": {} }
    ]);
    assert!(validate_form_templates(&dup_defaults)
        .as_deref()
        .is_some_and(|m| m.contains("Only one template can be the default.")));

    assert!(assert_valid_share_key(&json!(Uuid::new_v4().to_string())).is_ok());
    assert!(assert_valid_share_key(&json!("not-a-uuid")).is_err());
    assert!(assert_valid_share_key(&Value::Null).is_err());
}

#[test]
fn exhaustive_form_fields_visibility_settings_templates_and_ip_errors() {
    // Non-array / >50 fields / non-object / duplicate ID / bad ID / bad source
    assert!(validate_form_fields(&json!("bad"), FormTargetType::Incident).is_some());
    let too_many: Vec<Value> = (0..51).map(|i| json!({ "id": format!("q{i}") })).collect();
    assert!(validate_form_fields(&Value::Array(too_many), FormTargetType::Incident).is_some());

    let long_label = "a".repeat(FORM_FIELD_LABEL_MAX_LENGTH + 1);
    let long_help = "h".repeat(FORM_FIELD_HELP_TEXT_MAX_LENGTH + 1);
    let long_opt = "o".repeat(FORM_QUESTION_OPTION_MAX_LENGTH + 1);
    let many_opts = (0..101)
        .map(|i| format!("opt{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let cid = Uuid::new_v4().to_string();

    let bad_fields = json!([
        "not-an-object",
        { "id": "-bad!", "source": "BadSource", "label": "X" },
        { "id": "q1", "source": "Question", "label": "", "helpText": 123, "isRequired": "yes", "isHidden": "no", "type": "BadType" },
        { "id": "q1", "source": "Question", "label": long_label, "helpText": long_help, "isRequired": true, "isHidden": true, "type": "Dropdown", "dropdownOptions": 42 },
        { "id": "q2", "source": "Question", "label": "Empty Drop", "type": "Dropdown", "dropdownOptions": "" },
        { "id": "q3", "source": "Question", "label": "Many Drop", "type": "MultiSelectDropdown", "dropdownOptions": many_opts },
        { "id": "q4", "source": "Question", "label": "Dup Opt", "type": "Dropdown", "dropdownOptions": format!("{long_opt}\ndup\ndup") },
        { "id": "q5", "source": "Question", "label": "Structured", "type": "Dropdown", "dropdownOptions": "[{\"value\":\"Alpha\",\"color\":\"#fff\"},\"Beta\",{\"label\":\"Gamma\"},123]" },
        { "id": "q6", "source": "TargetField", "label": "BadTF", "targetField": "doesNotExist" },
        { "id": "q7", "source": "TargetField", "label": "NonChoiceAllowed", "targetField": "title", "allowedOptionIds": [cid], "isRequired": false, "visibleWhen": { "fieldId": "q5", "operator": "equals", "value": "Alpha" } },
        { "id": "q8", "source": "TargetField", "label": "BadAllowedType", "targetField": "incidentSeverityId", "allowedOptionIds": "not-arr" },
        { "id": "q9", "source": "TargetField", "label": "BadAllowedUuid", "targetField": "monitorIds", "allowedOptionIds": ["not-uuid"] },
        { "id": "q10", "source": "TargetField", "label": "EmptyMustChoose", "targetField": "monitorIds", "allowedOptionIds": [] },
        { "id": "q11", "source": "TargetCustomField", "label": "BadCF", "customFieldId": "bad" },
        { "id": "q12", "source": "TargetCustomField", "label": "CF1", "customFieldId": cid },
        { "id": "q13", "source": "TargetCustomField", "label": "CF2", "customFieldId": cid },
        { "id": "q14", "source": "Submitter", "label": "BadSub", "submitterField": "Phone" },
        { "id": "q15", "source": "Submitter", "label": "Sub1", "submitterField": "Email" },
        { "id": "q16", "source": "Submitter", "label": "Sub2", "submitterField": "Email" },
        { "id": "q17", "source": "Question", "label": "Vis1", "type": "Text", "visibleWhen": "bad" },
        { "id": "q18", "source": "Question", "label": "Vis2", "type": "Text", "visibleWhen": { "fieldId": "q18", "operator": "bad-op", "value": 99 } },
        { "id": "q19", "source": "Question", "label": "Vis3", "type": "Text", "visibleWhen": { "fieldId": "missing", "operator": "is-empty" } }
    ]);
    let msg = validate_form_fields(&bad_fields, FormTargetType::Incident);
    assert!(msg.as_deref().is_some_and(|m| m.contains("more problem")));

    // Target-required hidden & conditional checks on ScheduledMaintenance
    let hidden_starts = json!([
        { "id": "t", "source": "TargetField", "targetField": "title", "label": "Title", "isRequired": true },
        { "id": "s", "source": "TargetField", "targetField": "startsAt", "label": "Starts", "isRequired": true, "isHidden": true },
        { "id": "e", "source": "TargetField", "targetField": "endsAt", "label": "Ends", "isRequired": false }
    ]);
    let hm = validate_form_fields(&hidden_starts, FormTargetType::ScheduledMaintenance);
    assert!(hm
        .as_deref()
        .is_some_and(|m| m.contains("cannot be hidden") && m.contains("must be required")));

    // Target settings: Title, Id, Ids (>100 & invalid), Boolean, Url (too long, invalid, non-string)
    let too_many_ids: Vec<Value> = (0..101)
        .map(|_| json!(Uuid::new_v4().to_string()))
        .collect();
    let long_url = format!("https://example.com/{}", "a".repeat(WEBHOOK_URL_MAX_LENGTH));
    assert!(validate_form_target_settings(&json!("not-obj"), FormTargetType::Alert).is_some());
    let bad_settings = json!({
        "titlePrefix": 123,
        "alertSeverityId": "not-uuid",
        "labelIds": too_many_ids,
        "monitorIds": ["bad-uuid"],
        "webhookUrl": long_url
    });
    assert!(validate_form_target_settings(&bad_settings, FormTargetType::Alert).is_some());
    let bad_settings2 = json!({
        "titlePrefix": "x".repeat(120),
        "shouldStatusPageSubscribersBeNotifiedOnEventCreated": "yes",
        "webhookUrl": "https://[::1"
    });
    assert!(
        validate_form_target_settings(&bad_settings2, FormTargetType::ScheduledMaintenance)
            .is_some()
    );
    assert!(validate_form_target_settings(
        &json!({ "webhookUrl": 99, "labelIds": "bad" }),
        FormTargetType::Incident
    )
    .is_some());

    // Templates validation: non-array, >50, non-obj, bad id/dup id, bad name/long/dup, bad isDefault, bad fieldSettings, bad answers
    assert!(validate_form_templates(&json!("bad")).is_some());
    let too_many_t: Vec<Value> = (0..51)
        .map(|i| json!({ "id": format!("t{i}"), "name": format!("N{i}") }))
        .collect();
    assert!(validate_form_templates(&Value::Array(too_many_t)).is_some());
    let mut big_fs = Map::new();
    for i in 0..51 {
        big_fs.insert(format!("f{i}"), json!("Required"));
    }
    let bad_tpls = json!([
        "not-obj",
        { "id": "-bad", "name": "", "isDefault": "yes", "fieldSettings": "bad", "answers": "bad" },
        { "id": "t1", "name": "a".repeat(101), "fieldSettings": Value::Object(big_fs.clone()), "answers": Value::Object(big_fs) },
        { "id": "t1", "name": "Ok", "fieldSettings": { "-bad": "Required" }, "answers": { "-bad": "v" } },
        { "id": "t2", "name": "ok", "fieldSettings": { "f1": "InvalidMode" }, "answers": { "f1": { "nested": 1 } } },
        { "id": "t3", "name": "Good", "fieldSettings": { "f1": "Optional" }, "answers": { "f1": ["a", "b"], "f2": 12, "f3": true } }
    ]);
    assert!(validate_form_templates(&bad_tpls).is_some());

    // IP allowlist: non-string, >5 problems, long entry quoting
    assert!(validate_form_ip_allowlist(&json!(123)).is_some());
    let long_ip = "x".repeat(90);
    let many_bad_ips = format!("bad1\nbad2\nbad3\nbad4\nbad5\n{long_ip}\nbad7");
    assert!(validate_form_ip_allowlist(&json!(many_bad_ips))
        .as_deref()
        .is_some_and(|m| m.contains("more lines are")));

    // FormTargetType permission prefixes & assert_may_set_up_target non-root refusal
    let non_root = InteractionProps::default();
    for target in [
        FormTargetType::Incident,
        FormTargetType::Alert,
        FormTargetType::ScheduledMaintenance,
    ] {
        let err = assert_may_set_up_target(target, &non_root);
        assert!(err.is_err());
    }
    assert_eq!(FormTargetType::parse("Unknown"), None);
}
