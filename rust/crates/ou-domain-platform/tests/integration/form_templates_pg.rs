//! The templates of a form answer its questions as visitors are asked them (#17079): a form is
//! not saved with an answer that a submission would be refused for.

use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_domain_platform::public_form::register_form_template_hooks;
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_pg_table(name).ok_or_else(|| DbError::Database(format!("no table {name}")))
}

fn row(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(row) => row,
        _ => Map::new(),
    }
}

async fn create(service: &PgService, name: &str, record: Value) -> Result<Uuid, DbError> {
    let props = InteractionProps::root();
    let created = service
        .create(table(name)?, row(record), &props, Vec::new())
        .await?;
    let id = created.record.get("_id").and_then(Value::as_str);
    id.and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| DbError::Database("no id".to_string()))
}

async fn update(service: &PgService, form: Uuid, data: Value) -> Result<(), DbError> {
    let query = row(json!({"_id": form}));
    let update = UpdateBy::new(query, row(data), InteractionProps::root());
    service.update_by(table("Form")?, update).await.map(|_| ())
}

fn why<T>(refused: Result<T, DbError>) -> String {
    match refused {
        Err(DbError::BadData(why)) => why,
        Err(other) => format!("another error: {other}"),
        Ok(_) => "not refused".to_string(),
    }
}

fn template(id: &str, name: &str, answers: Value) -> Value {
    json!({"id": id, "name": name, "answers": answers})
}

#[tokio::test]
async fn a_template_answers_only_what_its_forms_questions_take() -> Res<()> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut hooks = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(&mut hooks, &ou_model_hooks::ModelHookDeps::new())?;
    register_form_template_hooks(&mut hooks)?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool, None)), config);
    let project = json!({"name": "Acme", "slug": format!("acme-{}", Uuid::new_v4().simple())});
    let project = create(&service, "Project", project).await?;
    let mut labels = Vec::new();
    for name in ["billing", "login"] {
        let label = json!({"projectId": project, "name": name, "slug": name, "color": "#2ab57d"});
        labels.push(create(&service, "Label", label).await?.to_string());
    }
    let questions = json!([
        {"id": "title", "source": "TargetField", "targetField": "title", "label": "Title", "isRequired": true},
        {"id": "area", "source": "Question", "type": "Dropdown", "label": "Area", "dropdownOptions": "Website\nApp", "isRequired": false},
        {"id": "about", "source": "TargetField", "targetField": "labels", "label": "Labels", "allowedOptionIds": labels, "isRequired": false},
        {"id": "proof", "source": "Question", "type": "File", "label": "Screenshot", "isRequired": false},
    ]);
    let form = |templates: Value| json!({"projectId": project, "name": "Ask us", "targetType": "Incident", "fields": questions, "templates": templates});
    let stranger = Uuid::new_v4().to_string();
    for (answers, refusal) in [
        (json!({"area": "Phone"}), "Template 1 (\"Outage\"): Area must be one of the options the form lists.".to_string()),
        (json!({"gone": "x"}), "Template 1 (\"Outage\") answers a question the form does not ask (gone).".to_string()),
        (json!({"proof": "x"}), "Template 1 (\"Outage\"): Screenshot takes files, which whoever fills the form in chooses. A template cannot answer it.".to_string()),
    ] {
        let refused = create(&service, "Form", form(json!([template("t1", "Outage", answers)]))).await;
        assert_eq!(why(refused), refusal);
    }
    let named = template("t1", "Outage", json!({"about": [labels[0], stranger]}));
    let refused = why(create(&service, "Form", form(json!([named]))).await);
    assert!(
        refused.starts_with("Template 1 (\"Outage\"): Labels"),
        "{refused}"
    );

    let suits = template("t1", "Outage", json!({"area": "Website", "about": labels}));
    let saved = create(&service, "Form", form(json!([suits]))).await?;

    // A template that is saved again as it was is not judged again, only what is new in the list.
    let fewer = json!([questions[0], questions[2]]);
    update(&service, saved, json!({"fields": fewer})).await?;
    let more = template("t2", "Login", json!({"title": "Nobody can sign in"}));
    update(&service, saved, json!({"templates": [suits, more]})).await?;
    let wrong = template("t2", "Login", json!({"area": "App"}));
    let refused = update(&service, saved, json!({"templates": [suits, wrong]})).await;
    assert_eq!(
        why(refused),
        "Template 2 (\"Login\") answers a question the form does not ask (area)."
    );

    // A question the maintenance event cannot do without is always asked, and required.
    let window = json!([
        {"id": "title", "source": "TargetField", "targetField": "title", "label": "Title", "isRequired": true},
        {"id": "from", "source": "TargetField", "targetField": "startsAt", "label": "From", "isRequired": true},
        {"id": "to", "source": "TargetField", "targetField": "endsAt", "label": "To", "isRequired": true},
    ]);
    let hiding = json!([{"id": "t1", "name": "Patch", "fieldSettings": {"from": "Hidden", "to": "Optional"}}]);
    let maintenance = json!({"projectId": project, "name": "Plan", "targetType": "ScheduledMaintenance", "fields": window, "templates": hiding});
    assert_eq!(
        why(create(&service, "Form", maintenance).await),
        "Template 1 (\"Patch\"): From cannot be hidden: a maintenance event cannot be created without it. Template 1 (\"Patch\"): To cannot be optional: a maintenance event cannot be created without it."
    );
    Ok(())
}
