//! A person's read-only mark on one tool of an external MCP server, as Node's
//! `ExternalMcpToolReadOnlyMarkService` takes it, and a server's tools as a mark reads them
//! (`ExternalMcpServerTool`, `getExternalMcpToolReadOnlyStatus`). Node's words and answers come
//! from its tests (`ExternalMcpToolReadOnlyMarkService.test.ts`, `ExternalMcpServerTool.test.ts`,
//! `ExternalMcpToolReadOnlyMark.test.ts`) and from running its code on the same input.

use std::error::Error;

use ou_ai::external_mcp_tools::{
    external_mcp_tool_read_only_status, is_external_mcp_tool_fingerprint,
    read_external_mcp_server_tool, read_external_mcp_server_tools, ExternalMcpServerTool,
    ExternalMcpToolReadOnlyStatus as Status, MAX_EXTERNAL_MCP_SERVER_TOOLS,
    MAX_EXTERNAL_MCP_TOOL_NAME_CHARS,
};
use ou_ai::hooks::external_mcp_tool_read_only_mark::{
    external_mcp_tool_not_fingerprinted_message, external_mcp_tool_not_read_message,
    external_mcp_tool_reads_only_message, external_mcp_tool_server_marks_change_message,
    EXTERNAL_MCP_TOOL_MARK_NEEDS_A_PERSON_MESSAGE, EXTERNAL_MCP_TOOL_MARK_SERVER_NOT_FOUND_MESSAGE,
    EXTERNAL_MCP_TOOL_MARK_SERVER_REQUIRED_MESSAGE, EXTERNAL_MCP_TOOL_MARK_TOOL_REQUIRED_MESSAGE,
};
use ou_ai::hooks::ExternalMcpToolReadOnlyMarkHooks;
use ou_ai::store::memory::InMemoryProject;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, PgRow, PgService,
    UserType,
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::common::{Stores, TestResult, OTHER_PROJECT, OTHER_USER, PROJECT, USER};
use crate::hooks::{ids_read, member, object, registry, service, table};
use crate::logged::Logged;

/// Node's words (`ExternalMcpToolReadOnlyMarkService.ts`).
const NEEDS_A_PERSON: &str = "Only a person signed in to OneUptime can mark a tool read-only: an API key, a workflow or OneUptime itself cannot.";
const SERVER_REQUIRED: &str = "externalMcpServerId is required";
const TOOL_REQUIRED: &str = "toolName is required";
const SERVER_NOT_FOUND: &str = "MCP server not found, or you do not have access to it.";

fn not_read(tool: &str) -> String {
    format!("OneUptime has not read a tool named \"{tool}\" on this server. Test the connection to read its tools again.")
}

fn reads_only(tool: &str) -> String {
    format!("{tool} needs no mark: its server marks it read-only already.")
}

fn server_marks_change(tool: &str) -> String {
    format!("{tool} cannot be marked read-only: its server marks it as one that may change something (readOnlyHint false or destructiveHint true).")
}

fn not_fingerprinted(tool: &str) -> String {
    format!(
        "Test the connection again first: OneUptime read {tool} before it kept what a mark holds."
    )
}

/// A fingerprint of 64 `digit`s.
fn fingerprint(digit: char) -> String {
    digit.to_string().repeat(64)
}

/// A server's tools, stored as Test connection stores them.
fn stored_tools() -> Value {
    json!([
        {"name": "k8s_get_resources", "description": "List Kubernetes resources with kubectl.", "readsOnly": false, "fingerprint": fingerprint('a')},
        {"name": "get_pod_status", "readsOnly": true, "fingerprint": fingerprint('c')},
        {"name": "k8s_delete_pod", "readsOnly": false, "serverMarksAsChange": true, "fingerprint": fingerprint('b')},
        {"name": "invoke_agent", "description": "Invoke a kAgent agent.", "readsOnly": false, "fingerprint": fingerprint('f'), "markRefusal": {"kind": "NameSaysItChanges", "word": "invoke"}},
        {"name": "k8s_get_events", "description": "List Kubernetes events.", "readsOnly": false}
    ])
}

/// A server of `project` holding `tools`, created as OneUptime.
async fn add_server(
    service: &PgService,
    project: Uuid,
    tools: Value,
) -> Result<String, Box<dyn Error>> {
    let id = Uuid::new_v4().to_string();
    service
        .create(
            table("ExternalMcpServer")?,
            object(json!({
                "_id": id, "projectId": project.to_string(), "name": "kagent",
                "url": "https://mcp.example.com/mcp", "authType": "None", "isEnabled": true,
                "tools": tools,
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    Ok(id)
}

/// The mark `id` as its row holds it.
async fn mark_row(service: &PgService, id: &str) -> Result<PgRow, Box<dyn Error>> {
    let select = object(json!({
        "_id": true, "projectId": true, "externalMcpServerId": true, "toolName": true,
        "toolFingerprint": true, "createdByUserId": true,
    }));
    let id = Uuid::parse_str(id)?;
    Ok(service
        .find_one_by_id(
            table("ExternalMcpToolReadOnlyMark")?,
            id,
            Some(&select),
            &InteractionProps::root(),
        )
        .await?
        .ok_or("no mark")?)
}

/// Marks a tool as `props`, through the mark's own create; the new mark's id.
async fn mark(
    service: &PgService,
    data: Value,
    props: &InteractionProps,
) -> Result<String, DbError> {
    let created = service
        .create(
            table("ExternalMcpToolReadOnlyMark").map_err(DbError::Database)?,
            object(data),
            props,
            Vec::new(),
        )
        .await?;
    Ok(created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}

#[test]
fn a_mark_is_refused_in_node_s_words() {
    assert_eq!(
        EXTERNAL_MCP_TOOL_MARK_NEEDS_A_PERSON_MESSAGE,
        NEEDS_A_PERSON
    );
    assert_eq!(
        EXTERNAL_MCP_TOOL_MARK_SERVER_REQUIRED_MESSAGE,
        SERVER_REQUIRED
    );
    assert_eq!(EXTERNAL_MCP_TOOL_MARK_TOOL_REQUIRED_MESSAGE, TOOL_REQUIRED);
    assert_eq!(
        EXTERNAL_MCP_TOOL_MARK_SERVER_NOT_FOUND_MESSAGE,
        SERVER_NOT_FOUND
    );
    for tool in ["k8s_get_secrets", "get_pod_status"] {
        assert_eq!(external_mcp_tool_not_read_message(tool), not_read(tool));
        assert_eq!(external_mcp_tool_reads_only_message(tool), reads_only(tool));
        assert_eq!(
            external_mcp_tool_server_marks_change_message(tool),
            server_marks_change(tool)
        );
        assert_eq!(
            external_mcp_tool_not_fingerprinted_message(tool),
            not_fingerprinted(tool)
        );
    }
}

#[test]
fn a_fingerprint_is_64_lower_case_hex_digits() {
    assert!(is_external_mcp_tool_fingerprint(&fingerprint('a')));
    assert!(is_external_mcp_tool_fingerprint(
        &"0123456789abcdef".repeat(4)
    ));
    assert!(!is_external_mcp_tool_fingerprint(&fingerprint('A')));
    assert!(!is_external_mcp_tool_fingerprint(&"a".repeat(63)));
    assert!(!is_external_mcp_tool_fingerprint(&format!(
        "{}g",
        "a".repeat(63)
    )));
    assert!(!is_external_mcp_tool_fingerprint(&"a".repeat(65)));
}

#[test]
fn a_server_s_tools_are_read_as_node_reads_them() -> TestResult {
    // Each tool's name and whether its server marks it read-only.
    let tools = read_external_mcp_server_tools(&json!([
        {"name": "describe_instances", "title": "Describe instances", "description": "Lists instances.", "readsOnly": true},
        {"name": "restart_service", "readsOnly": false},
    ]));
    let read: Vec<(&str, bool)> = tools
        .iter()
        .map(|tool| (tool.name.as_str(), tool.reads_only))
        .collect();
    assert_eq!(
        read,
        [("describe_instances", true), ("restart_service", false)]
    );
    // What is not a tool is left out, and so is a name given twice: the first is kept.
    let tools = read_external_mcp_server_tools(&json!([
        null, "tool", [], {"name": ""}, {"name": 5}, {"name": "a", "readsOnly": "yes"},
        {"name": "a", "readsOnly": true}, {"name": "n".repeat(129)},
    ]));
    assert_eq!(
        tools,
        [ExternalMcpServerTool {
            name: "a".to_string(),
            reads_only: false,
            server_marks_as_change: false,
            fingerprint: None,
        }]
    );
    assert!(read_external_mcp_server_tools(&json!("not a list")).is_empty());
    // At most so many, of those that are tools, each name once, in the order listed.
    let stored: Vec<Value> = (0..MAX_EXTERNAL_MCP_SERVER_TOOLS + 5)
        .map(|index| json!({"name": format!("tool_{index}")}))
        .collect();
    assert_eq!(
        read_external_mcp_server_tools(&Value::Array(stored)).len(),
        MAX_EXTERNAL_MCP_SERVER_TOOLS
    );
    let stored: Vec<Value> = (0..210)
        .map(|index| {
            if index % 3 == 0 {
                json!({"name": ""})
            } else {
                json!({"name": format!("tool_{}", index % 150)})
            }
        })
        .collect();
    let tools = read_external_mcp_server_tools(&Value::Array(stored));
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names.len(), 100);
    assert_eq!(names[..3], ["tool_1", "tool_2", "tool_4"]);
    assert_eq!(names.last(), Some(&"tool_149"));
    let stored: Vec<Value> = (0..250)
        .map(|index| {
            if index == 0 {
                Value::Null
            } else {
                json!({"name": format!("t{index}")})
            }
        })
        .collect();
    let tools = read_external_mcp_server_tools(&Value::Array(stored));
    assert_eq!(tools.len(), MAX_EXTERNAL_MCP_SERVER_TOOLS);
    assert_eq!(tools.last().map(|tool| tool.name.as_str()), Some("t200"));

    // A name is held to its length as stored, in UTF-16 units, and kept trimmed as JavaScript
    // trims.
    assert_eq!(MAX_EXTERNAL_MCP_TOOL_NAME_CHARS, 128);
    assert_eq!(
        read_external_mcp_server_tool(&json!({"name": format!(" {}", "n".repeat(128))})),
        None
    );
    let trimmed = read_external_mcp_server_tool(&json!({"name": "\u{feff} k8s_get_pods\u{a0}"}))
        .ok_or("no tool")?;
    assert_eq!(trimmed.name, "k8s_get_pods");
    let astral =
        read_external_mcp_server_tool(&json!({"name": "\u{1d4b3}".repeat(64)})).ok_or("no tool")?;
    assert_eq!(astral.name.encode_utf16().count(), 128);
    assert_eq!(
        read_external_mcp_server_tool(&json!({"name": "\u{1d4b3}".repeat(65)})),
        None
    );
    // Only a literal true is the server's word; only a fingerprint is kept as one.
    for raw in [
        json!({"name": "a", "serverMarksAsChange": "true", "readsOnly": 1}),
        json!({"name": "a", "fingerprint": fingerprint('A')}),
        json!({"name": "a", "fingerprint": 12}),
    ] {
        assert_eq!(
            read_external_mcp_server_tool(&raw),
            Some(ExternalMcpServerTool {
                name: "a".to_string(),
                reads_only: false,
                server_marks_as_change: false,
                fingerprint: None,
            }),
            "{raw}"
        );
    }
    let marked = read_external_mcp_server_tool(&json!({
        "name": "k8s_delete_pod", "serverMarksAsChange": true, "fingerprint": fingerprint('b'),
    }))
    .ok_or("no tool")?;
    assert!(marked.server_marks_as_change);
    assert_eq!(marked.fingerprint, Some(fingerprint('b')));
    Ok(())
}

/// A tool its server says nothing about, holding `fingerprint`.
fn tool(fingerprint: Option<String>) -> ExternalMcpServerTool {
    ExternalMcpServerTool {
        name: "k8s_get_resources".to_string(),
        reads_only: false,
        server_marks_as_change: false,
        fingerprint,
    }
}

#[test]
fn a_tool_is_read_only_by_its_server_s_word_or_by_a_mark_that_holds() {
    let (a, b) = (fingerprint('a'), fingerprint('b'));
    let both_words = ExternalMcpServerTool {
        reads_only: true,
        server_marks_as_change: true,
        ..tool(Some(a.clone()))
    };
    // The server's read-only word comes first, whatever the marks say.
    assert_eq!(
        external_mcp_tool_read_only_status(&both_words, &[Some(b.as_str())]),
        Status::ServerMarksReadOnly
    );
    // A tool the server marks as a change is never read-only, even marked.
    let change = ExternalMcpServerTool {
        server_marks_as_change: true,
        ..tool(Some(a.clone()))
    };
    assert_eq!(
        external_mcp_tool_read_only_status(&change, &[Some(a.as_str())]),
        Status::ServerMarksChange
    );
    // With no mark, a tool its server says nothing about may change something.
    assert_eq!(
        external_mcp_tool_read_only_status(&tool(Some(a.clone())), &[]),
        Status::NotMarked
    );
    // A mark holds while the tool's fingerprint is the one it holds.
    assert_eq!(
        external_mcp_tool_read_only_status(&tool(Some(a.clone())), &[Some(a.as_str())]),
        Status::MarkedReadOnly
    );
    // A changed definition drops the mark.
    assert_eq!(
        external_mcp_tool_read_only_status(&tool(Some(b.clone())), &[Some(a.as_str())]),
        Status::MarkLapsed
    );
    // A tool read before fingerprints existed holds no mark.
    assert_eq!(
        external_mcp_tool_read_only_status(&tool(None), &[Some(a.as_str())]),
        Status::MarkLapsed
    );
    // A mark with no fingerprint holds nothing.
    assert_eq!(
        external_mcp_tool_read_only_status(&tool(Some(a.clone())), &[None, None]),
        Status::MarkLapsed
    );
    // Of several marks, one that matches is enough.
    assert_eq!(
        external_mcp_tool_read_only_status(
            &tool(Some(a.clone())),
            &[Some(b.as_str()), Some(a.as_str())]
        ),
        Status::MarkedReadOnly
    );
}

#[tokio::test]
async fn a_project_admin_marks_a_tool_its_server_says_nothing_about() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres_with(registry()?).await?);
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let service = service(&stores)?;
    let marks = table("ExternalMcpToolReadOnlyMark")?;
    let server = add_server(service, PROJECT, stored_tools()).await?;
    let other_server = add_server(service, PROJECT, stored_tools()).await?;
    let admin = member(USER, &["ProjectAdmin"]);

    // The mark holds the tool as OneUptime read it: named as the server names it, with the
    // fingerprint OneUptime took from what it read, whatever the request said.
    let first = mark(
        service,
        json!({"externalMcpServerId": server, "toolName": "  k8s_get_resources ", "toolFingerprint": "0".repeat(64)}),
        &admin,
    )
    .await?;
    let row = mark_row(service, &first).await?;
    assert_eq!(row.get("toolName"), Some(&json!("k8s_get_resources")));
    assert_eq!(row.get("toolFingerprint"), Some(&json!(fingerprint('a'))));
    assert_eq!(row.get("externalMcpServerId"), Some(&json!(server)));
    assert_eq!(row.get("projectId"), Some(&json!(PROJECT.to_string())));
    // A request that sends no fingerprint gets the one OneUptime read; a server named by the
    // relation alone is kept in the id column.
    let elsewhere = mark(
        service,
        json!({"externalMcpServer": {"_id": other_server}, "toolName": "k8s_get_resources"}),
        &admin,
    )
    .await?;
    let row = mark_row(service, &elsewhere).await?;
    assert_eq!(row.get("externalMcpServerId"), Some(&json!(other_server)));
    assert_eq!(row.get("toolFingerprint"), Some(&json!(fingerprint('a'))));
    // A tool stored with a legacy markRefusal is marked like any other.
    let legacy = mark(
        service,
        json!({"externalMcpServerId": server, "toolName": "invoke_agent"}),
        &admin,
    )
    .await?;
    assert_eq!(
        mark_row(service, &legacy).await?.get("toolFingerprint"),
        Some(&json!(fingerprint('f')))
    );

    // Marking the tool again takes its earlier marks on that server away - another server's
    // mark of a tool of that name, and the server's marks of other tools, stay.
    let owner = member(OTHER_USER, &["ProjectOwner"]);
    let again = mark(
        service,
        json!({"externalMcpServerId": server, "toolName": "k8s_get_resources"}),
        &owner,
    )
    .await?;
    let mut expected = vec![again, elsewhere, legacy];
    expected.sort();
    assert_eq!(
        ids_read(service, marks, json!({}), &InteractionProps::root()).await?,
        expected
    );

    // What can never be marked is refused, in Node's words, and nothing is saved.
    for (tool, message) in [
        ("get_pod_status", reads_only("get_pod_status")),
        ("k8s_delete_pod", server_marks_change("k8s_delete_pod")),
        ("k8s_get_events", not_fingerprinted("k8s_get_events")),
        ("k8s_get_secrets", not_read("k8s_get_secrets")),
    ] {
        let refused = mark(
            service,
            json!({"externalMcpServerId": server, "toolName": tool}),
            &admin,
        )
        .await;
        assert_eq!(refused, Err(DbError::BadData(message)), "{tool}");
    }
    // Only a person marks a tool: OneUptime itself never does.
    let refused = mark(
        service,
        json!({"projectId": PROJECT.to_string(), "externalMcpServerId": server, "toolName": "k8s_get_resources"}),
        &InteractionProps::root(),
    )
    .await;
    assert_eq!(
        refused,
        Err(DbError::NotAuthorized(NEEDS_A_PERSON.to_string()))
    );
    assert_eq!(
        ids_read(service, marks, json!({}), &InteractionProps::root()).await?,
        expected
    );
    Ok(())
}

#[tokio::test]
async fn a_mark_names_a_person_a_server_of_the_project_and_a_tool_read_on_it() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres_with(registry()?).await?);
    let hex_project = Uuid::from_u128(0xaaaa_aaaa_aaaa_4aaa_8aaa_aaaa_aaaa_aaaa);
    for project in [PROJECT, OTHER_PROJECT, hex_project] {
        stores
            .add_project(project, &InMemoryProject::default())
            .await?;
    }
    let service = service(&stores)?;
    let ctx = HookContext {
        service,
        table: table("ExternalMcpToolReadOnlyMark")?,
    };
    let server = add_server(service, PROJECT, stored_tools()).await?;
    let theirs = add_server(service, OTHER_PROJECT, stored_tools()).await?;
    let hex_server = add_server(service, hex_project, stored_tools()).await?;
    let never_read = add_server(service, PROJECT, Value::Null).await?;
    let person = InteractionProps::for_user(USER.to_string(), Some(PROJECT.to_string()));
    let refusal = |data: Value, props: InteractionProps| async move {
        ExternalMcpToolReadOnlyMarkHooks
            .on_before_create(ctx, CreateBy::new(object(data), props))
            .await
            .err()
    };
    let bad = |message: &str| Some(DbError::BadData(message.to_string()));

    // An API key, OneUptime itself and a workflow never mark a tool.
    let api_key = InteractionProps::for_api_key(
        PROJECT.to_string(),
        Uuid::new_v4().to_string(),
        None::<String>,
    );
    let mut root = InteractionProps::root();
    root.tenant_id = Some(PROJECT.to_string());
    let mut workflow = root.clone();
    workflow.user_type = UserType::Workflow;
    workflow.workflow_id = Some(Uuid::new_v4().to_string());
    let mut nobody = person.clone();
    nobody.user_id = Some(String::new());
    for props in [api_key, root, workflow, nobody] {
        assert_eq!(
            refusal(
                json!({"externalMcpServerId": server, "toolName": "k8s_get_resources"}),
                props
            )
            .await,
            Some(DbError::NotAuthorized(NEEDS_A_PERSON.to_string()))
        );
    }

    // A request that names no server or tool.
    for (data, message) in [
        (json!({"toolName": "k8s_get_resources"}), SERVER_REQUIRED),
        (
            json!({"externalMcpServerId": "not-an-id", "toolName": "k8s_get_resources"}),
            SERVER_NOT_FOUND,
        ),
        (json!({"externalMcpServerId": server}), TOOL_REQUIRED),
        (
            json!({"externalMcpServerId": server, "toolName": "   "}),
            TOOL_REQUIRED,
        ),
        (
            json!({"externalMcpServerId": server, "toolName": 12}),
            TOOL_REQUIRED,
        ),
    ] {
        assert_eq!(
            refusal(data.clone(), person.clone()).await,
            bad(message),
            "{data}"
        );
    }
    // A tool name longer than any tool's is no tool of the server's.
    let long = format!("k8s_{}", "x".repeat(200));
    assert_eq!(
        refusal(
            json!({"externalMcpServerId": server, "toolName": long}),
            person.clone()
        )
        .await,
        bad(&not_read(&long))
    );
    // A write that names one server by its id and another by the relation is refused.
    let conflict = refusal(
        json!({"externalMcpServerId": server, "externalMcpServer": {"_id": theirs}, "toolName": "k8s_get_resources"}),
        person.clone(),
    )
    .await;
    assert!(
        matches!(&conflict, Some(DbError::BadData(message)) if message.contains("External MCP Server")),
        "{conflict:?}"
    );
    // A server whose tools OneUptime never read.
    assert_eq!(
        refusal(
            json!({"externalMcpServerId": never_read, "toolName": "k8s_get_resources"}),
            person.clone()
        )
        .await,
        bad(&not_read("k8s_get_resources"))
    );
    // A server of another project, a project read back as another's, or no project at all.
    let mut no_project = person.clone();
    no_project.tenant_id = None;
    for (data, props) in [
        (
            json!({"externalMcpServerId": theirs, "toolName": "k8s_get_resources"}),
            person.clone(),
        ),
        (
            json!({"projectId": hex_project.to_string().to_uppercase(), "externalMcpServerId": hex_server, "toolName": "k8s_get_resources"}),
            person.clone(),
        ),
        (
            json!({"externalMcpServerId": server, "toolName": "k8s_get_resources"}),
            no_project,
        ),
    ] {
        assert_eq!(
            refusal(data.clone(), props).await,
            bad(SERVER_NOT_FOUND),
            "{data}"
        );
    }
    // The tool is named as the server names it, with the fingerprint OneUptime took.
    let create = ExternalMcpToolReadOnlyMarkHooks
        .on_before_create(
            ctx,
            CreateBy::new(
                object(json!({"externalMcpServerId": server, "toolName": "  k8s_get_resources ", "toolFingerprint": "0".repeat(64)})),
                person.clone(),
            ),
        )
        .await?;
    assert_eq!(
        create.create_by.data.get("toolName"),
        Some(&json!("k8s_get_resources"))
    );
    assert_eq!(
        create.create_by.data.get("toolFingerprint"),
        Some(&json!(fingerprint('a')))
    );
    Ok(())
}

#[tokio::test]
async fn a_failure_to_take_earlier_marks_away_is_logged_and_the_new_mark_stays() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres_with(registry()?).await?);
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let service = service(&stores)?;
    let ctx = HookContext {
        service,
        table: table("ExternalMcpToolReadOnlyMark")?,
    };
    let server = Uuid::new_v4().to_string();
    let created =
        object(json!({"_id": Uuid::new_v4().to_string(), "toolName": "k8s_get_resources"}));
    let on_create =
        |data: Value, props: InteractionProps| OnCreate::new(CreateBy::new(object(data), props));
    let (logged, _guard) = Logged::start();

    // A person who may not delete marks cannot take them away: said in the logs, and the new
    // mark is handed back as it was.
    let mut again = on_create(
        json!({"externalMcpServerId": server, "toolName": "k8s_get_resources"}),
        member(USER, &[]),
    );
    let handed_back = ExternalMcpToolReadOnlyMarkHooks
        .on_create_success(ctx, &mut again, created.clone())
        .await?;
    assert_eq!(handed_back, created);
    let said = logged.with("could not take away the earlier read-only marks of k8s_get_resources");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains(&format!("External MCP server {server}: ")),
        "{said:?}"
    );

    // A create that kept no id, named no server or no tool takes nothing away.
    for (data, row) in [
        (
            json!({"externalMcpServerId": server, "toolName": "k8s_get_resources"}),
            object(json!({"toolName": "k8s_get_resources"})),
        ),
        (json!({"toolName": "k8s_get_resources"}), created.clone()),
        (json!({"externalMcpServerId": server}), created.clone()),
    ] {
        let mut onward = on_create(data, member(USER, &[]));
        let handed_back = ExternalMcpToolReadOnlyMarkHooks
            .on_create_success(ctx, &mut onward, row.clone())
            .await?;
        assert_eq!(handed_back, row);
    }
    assert_eq!(logged.with("could not take away").len(), 1);
    Ok(())
}
