use serde_json::json;

use super::*;
use crate::external_mcp::js_json::JsJson;

fn obj(pairs: Vec<(&str, JsJson)>) -> JsJson {
    JsJson::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn s(v: &str) -> JsJson {
    JsJson::String(v.to_string())
}

#[test]
fn mcp_tool_caution_word_splitting_choices_and_stored_tools_cover_all_branches() {
    // Word splitting: camelCase, ACRONYMWord, snake_case, digits
    assert_eq!(
        split_external_mcp_tool_words("getHTTPResponse2Now"),
        vec!["get", "http", "response2", "now"]
    );
    assert_eq!(
        split_external_mcp_tool_words("read_and_delete_pod"),
        vec!["read", "and", "delete", "pod"]
    );

    // find_change_verb_of_name: read joined with change vs read joined with read vs direct change
    assert_eq!(
        find_change_verb_of_name("list_and_delete_pods").as_deref(),
        Some("delete")
    );
    assert_eq!(find_change_verb_of_name("get_and_list_pods"), None);
    assert_eq!(
        find_change_verb_of_name("restartDeployment").as_deref(),
        Some("restart")
    );
    assert_eq!(find_change_verb_of_name("searchMetrics"), None);

    // read_choices: enum, const, oneOf (const + enum), anyOf, empty
    assert_eq!(
        read_choices(&obj(vec![(
            "enum",
            JsJson::Array(vec![s("GET"), s("POST")])
        )])),
        Some(vec!["GET".to_string(), "POST".to_string()])
    );
    assert_eq!(
        read_choices(&obj(vec![("const", s("DELETE"))])),
        Some(vec!["DELETE".to_string()])
    );
    assert_eq!(
        read_choices(&obj(vec![(
            "oneOf",
            JsJson::Array(vec![
                obj(vec![("const", s("PATCH"))]),
                obj(vec![("enum", JsJson::Array(vec![s("PUT")]))]),
            ])
        )])),
        Some(vec!["PATCH".to_string(), "PUT".to_string()])
    );
    assert_eq!(
        read_choices(&obj(vec![(
            "anyOf",
            JsJson::Array(vec![obj(vec![("const", s("GET"))])])
        )])),
        Some(vec!["GET".to_string()])
    );
    assert_eq!(read_choices(&obj(vec![("type", s("string"))])), None);

    // external_mcp_tool_mark_caution: name verb, runs-what-it-is-given, dry_run, selector without choices,
    // selector with POST choice, selector with GET-only choice (no caution), non-object properties
    let empty_schema = obj(vec![("type", s("object"))]);
    assert_eq!(
        external_mcp_tool_mark_caution("delete_user", &empty_schema).map(|c| c.kind),
        Some(MarkCautionKind::NameSaysItChanges)
    );
    let sql_schema = obj(vec![
        ("type", s("object")),
        (
            "properties",
            obj(vec![("sql", obj(vec![("type", s("string"))]))]),
        ),
    ]);
    assert_eq!(
        external_mcp_tool_mark_caution("inspect_db", &sql_schema).map(|c| c.kind),
        Some(MarkCautionKind::RunsWhatItIsGiven)
    );
    let dry_run_schema = obj(vec![
        ("type", s("object")),
        (
            "properties",
            obj(vec![("dry_run", obj(vec![("type", s("boolean"))]))]),
        ),
    ]);
    assert_eq!(
        external_mcp_tool_mark_caution("inspect_cluster", &dry_run_schema).map(|c| c.kind),
        Some(MarkCautionKind::ArgumentCanChange)
    );
    let open_selector_schema = obj(vec![
        ("type", s("object")),
        (
            "properties",
            obj(vec![("method", obj(vec![("type", s("string"))]))]),
        ),
    ]);
    assert_eq!(
        external_mcp_tool_mark_caution("http_query", &open_selector_schema).map(|c| c.kind),
        Some(MarkCautionKind::ArgumentCanChange)
    );
    let post_selector_schema = obj(vec![
        ("type", s("object")),
        (
            "properties",
            obj(vec![(
                "method",
                obj(vec![("enum", JsJson::Array(vec![s("GET"), s("POST")]))]),
            )]),
        ),
    ]);
    let post_caution = external_mcp_tool_mark_caution("http_query", &post_selector_schema);
    assert_eq!(
        post_caution.as_ref().and_then(|c| c.argument.as_deref()),
        Some("method")
    );
    let get_only_schema = obj(vec![
        ("type", s("object")),
        (
            "properties",
            obj(vec![(
                "method",
                obj(vec![("enum", JsJson::Array(vec![s("GET")]))]),
            )]),
        ),
    ]);
    assert!(external_mcp_tool_mark_caution("http_query", &get_only_schema).is_none());

    // read_mcp_tool_description: non-object, missing/empty/too-long name, non-object inputSchema
    assert!(read_mcp_tool_description(&s("bad")).is_none());
    assert!(read_mcp_tool_description(&obj(vec![])).is_none());
    assert!(read_mcp_tool_description(&obj(vec![("name", s("   "))])).is_none());
    assert!(read_mcp_tool_description(&obj(vec![("name", s(&"a".repeat(300)))])).is_none());
    let desc = read_mcp_tool_description(&obj(vec![
        ("name", s("check_status")),
        ("inputSchema", s("not-an-object")),
    ]));
    assert!(desc.is_some());

    // to_stored_tools: skips empty/too-long/duplicate names, truncates long title & description,
    // writes serverMarksAsChange, markCaution (with & without argument), argumentNames
    let tools = vec![
        McpToolDescription {
            name: "   ".to_string(),
            title: None,
            description: None,
            input_schema: empty_schema.clone(),
            reads_only: true,
            server_marks_as_change: false,
        },
        McpToolDescription {
            name: "a".repeat(300),
            title: None,
            description: None,
            input_schema: empty_schema.clone(),
            reads_only: true,
            server_marks_as_change: false,
        },
        McpToolDescription {
            name: "http_query".to_string(),
            title: Some("T".repeat(250)),
            description: Some("D".repeat(1200)),
            input_schema: post_selector_schema,
            reads_only: false,
            server_marks_as_change: true,
        },
        // Duplicate name skipped
        McpToolDescription {
            name: "http_query".to_string(),
            title: None,
            description: None,
            input_schema: empty_schema,
            reads_only: true,
            server_marks_as_change: false,
        },
    ];
    let stored = to_stored_tools(&tools);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0]["name"], json!("http_query"));
    assert_eq!(stored[0]["serverMarksAsChange"], json!(true));
    assert!(stored[0]["title"]
        .as_str()
        .is_some_and(|t| t.ends_with('…')));
    assert!(stored[0]["description"]
        .as_str()
        .is_some_and(|d| d.ends_with('…')));
    assert_eq!(stored[0]["markCaution"]["argument"], json!("method"));
    assert_eq!(stored[0]["argumentNames"], json!(["method"]));
}
