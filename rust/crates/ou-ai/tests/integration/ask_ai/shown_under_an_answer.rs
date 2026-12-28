//! What a turn's reads leave under its answer (`#16994`): each source in words the Dashboard
//! says in the reader's language, and what was found, drawn, with the source it came from.

use super::*;

/// Opens incident 42 of the project: its id.
async fn open_incident(f: &Fixture) -> Result<Uuid, Failure> {
    let mut levels: Vec<Uuid> = Vec::new();
    for sql in [
        r##"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order")
            VALUES (1, $1, 'Open', 'open', '#ff0000', 1) RETURNING "_id""##,
        r##"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
            VALUES (1, $1, 'Critical', 'critical', '#ff0000', 1) RETURNING "_id""##,
    ] {
        let id = sqlx::query_scalar(sql)
            .bind(f.project)
            .fetch_one(&f.pool)
            .await?;
        levels.push(id);
    }
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "Incident"
               (version, "projectId", title, slug, "incidentNumber", "currentIncidentStateId", "incidentSeverityId")
           VALUES (1, $1, 'Checkout down', 'checkout-down', 42, $2, $3) RETURNING "_id""#,
    )
    .bind(f.project)
    .bind(levels[0])
    .bind(levels[1])
    .fetch_one(&f.pool)
    .await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_keeps_what_its_reads_found_with_its_sources_in_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    crate::shared_reads::install();
    let script = vec![
        Reply::Call("query_incidents", r#"{"state":"active"}"#),
        // Nothing is found, so nothing is drawn.
        Reply::Call("query_runbooks", r#"{"skip":10}"#),
        Reply::Call("query_runbooks", "{}"),
        Reply::Answer("Checkout is down [C1], and there is a runbook for it [C3]."),
        Reply::Answer("Yes."),
    ];
    // Nothing here reads telemetry, so nothing asks this server for any.
    let telemetry: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        "http://127.0.0.1:9",
        "reader",
        "",
        "none",
    )?);
    let f = fixture_reading(pool, ScriptedProjectLlm::new(script), telemetry).await?;
    let incident = open_incident(&f).await?;
    sqlx::query(
        r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isEnabled", steps)
           VALUES (1, $1, 'Restart checkout', 'restart', TRUE, '[]'::jsonb)"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    let asked = f
        .ask(json!({
            "content": "Which incidents are open, and is there a runbook for them?",
            "permissionMode": "AskForApproval",
            "language": "en"
        }))
        .await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");

    let (status, _, citations) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(status, "Completed");
    let said: Vec<[&Value; 4]> = citations
        .as_array()
        .into_iter()
        .flatten()
        .map(|source| ["id", "label", "words", "target"].map(|key| &source[key]))
        .collect();
    let runbooks = |count: u64| {
        json!({
            "template": "Runbooks ({{count}} found)", "values": { "count": { "figure": count } },
        })
    };
    let list = json!({ "type": "Runbooks" });
    assert_eq!(
        said,
        [
            [
                &json!("C1"),
                &json!("Active incidents (1 total)"),
                &json!({
                    "template": "Active incidents ({{count}} total)",
                    "values": { "count": { "figure": 1 } },
                }),
                &json!({ "type": "Incidents" }),
            ],
            [
                &json!("C2"),
                &json!("Runbooks (0 found)"),
                &runbooks(0),
                &list
            ],
            [
                &json!("C3"),
                &json!("Runbooks (1 found)"),
                &runbooks(1),
                &list
            ],
        ]
    );

    let widgets = f.widgets_of(asked.assistant_message).await?;
    let drawn: Vec<[&Value; 4]> = widgets
        .as_array()
        .into_iter()
        .flatten()
        .map(|widget| ["id", "citationId", "type", "title"].map(|key| &widget[key]))
        .collect();
    assert_eq!(
        drawn,
        [
            [
                &json!("W1"),
                &json!("C1"),
                &json!("IncidentList"),
                &json!("Active incidents (1)")
            ],
            [
                &json!("W2"),
                &json!("C3"),
                &json!("Table"),
                &json!("Runbooks (1)")
            ],
        ]
    );
    let shown = &widgets[0]["data"]["items"][0];
    assert_eq!(
        (&shown["id"], &shown["title"]),
        (&json!(incident), &json!("Checkout down"))
    );
    assert_eq!(widgets[1]["data"]["rows"][0]["name"], "Restart checkout");

    // The model is told that the Dashboard draws them, and what the last answer was read from.
    let again = f
        .ask(json!({
            "content": "Is it still open?",
            "conversationId": asked.conversation.to_string(),
            "language": "en"
        }))
        .await?;
    assert_eq!(f.finished(again.run).await?, "Completed");
    let calls = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    let told: Vec<&str> = calls
        .last()
        .into_iter()
        .flat_map(|call| &call.messages)
        .map(|message| message.content.as_str())
        .collect();
    assert!(
        told[0].contains("do NOT re-paste large tables"),
        "{}",
        told[0]
    );
    assert!(
        told.iter().any(|said| {
            said.contains("[Evidence from this turn: C1 query_incidents(")
                && said.contains(" -> 1 rows (Active incidents (1 total));")
        }),
        "{told:?}"
    );
    Ok(())
}
