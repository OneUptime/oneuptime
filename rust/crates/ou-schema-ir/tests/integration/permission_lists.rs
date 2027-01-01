//! A route, a hook or a tool that lists permissions itself lets in everybody the table it stands
//! for lets in (#18827): a role added to a table is added to its lists too, or this test names
//! the list and the role.
//!
//! Best is no list at all: `ModelPermissions::names` is the table's own. A list that is there
//! names a permission of its table, such as `EditAlert`, and beside it every role that table
//! gives the same. One that lets in fewer, that names roles alone or that stands for no table
//! says so, with the reason, in [`OF_ITS_OWN`].
//!
//! Whoever is blocked from one permission of a list is refused what it lets everybody else do. So
//! nobody hands on a role that stands in a list with a permission they are blocked from, and a
//! list the tables do not have is one that `ou_db_pg` has to be told of ([`LISTS_FOR_BLOCKS`]).

use crate::sources::{server_files, without_tests};
use ou_schema_ir::{ch_tables, find_pg_table, permission_titles, pg_tables};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::error::Error;
use Says::{AllBut, Is, NoTable};

type TestResult = Result<(), Box<dyn Error>>;

/// What a list says of itself where the comparison does not hold.
#[derive(Debug, Clone, Copy)]
enum Says {
    /// It names roles alone, and is this list of a table: `AIRun.read`.
    Is(&'static str),
    /// It lets in everybody its table lets in, but these.
    AllBut(&'static [&'static str]),
    /// It stands for no table: why is said beside it.
    NoTable,
}

/// Why some lists are another than their table's, what each says of itself, and which they are:
/// the file, from its crate on, and the constant or the function the list is in.
type OwnLists = (&'static str, Says, &'static [&'static str]);

/// The lists that are not simply their table's.
const OF_ITS_OWN: &[OwnLists] = &[
    (
        "Code fixes are AI runs.",
        Is("AIRun.read"),
        &["ou-ai/src/code_task/access.rs AI_RUN_READERS"],
    ),
    (
        "The records counted are the ones a shorter retention deletes.",
        Is("Project.incidentRetentionInDays.update"),
        &["ou-domain-core/src/projects/mod.rs count_resolved_record_retention"],
    ),
    (
        "Connecting a project to a workspace saves its token.",
        Is("WorkspaceProjectAuthToken.update"),
        &["ou-domain-platform/src/dashboards_integrations/video_and_ai_query.rs MANAGE_CONNECTION_PERMISSIONS"],
    ),
    (
        "Who may uninstall a workspace's app asks everybody to connect.",
        Is("WorkspaceProjectAuthToken.delete"),
        &["ou-domain-platform/src/workspace_routes.rs ASK_TO_CONNECT_PERMISSIONS"],
    ),
    (
        "Whoever may change an AI connection tests and reads it.",
        Is("LlmObservabilityConnection.update"),
        &["ou-ai/src/insights_api.rs LLM_CONNECTION_OPERATE_PERMISSIONS"],
    ),
    (
        "Exporting the audit log, testing and reading the export are one permission.",
        Is("AuditLogExport.update"),
        &["ou-ee/src/pg_governance/routes.rs AUDIT_LOG_EXPORT_ADMIN_PERMISSIONS"],
    ),
    (
        "Who runs the project's clouds sends a report of their costs outside it.",
        Is("CloudConnection.update"),
        &["ou-model-hooks/src/cloud_cost_report.rs CLOUD_COST_REPORT_OUTSIDE_PERMISSIONS"],
    ),
    (
        "Watching a recording takes more than reading that there is one.",
        AllBut(&["ReadRumSessionReplay"]),
        &["ou-analytics-api/src/session_replay/access.rs SESSION_REPLAY_PAYLOAD_PERMISSIONS"],
    ),
    (
        "Reading who the visitor was takes more than watching.",
        AllBut(&["ReadRumSessionReplay", "TelemetryAdmin"]),
        &["ou-analytics-api/src/session_replay/access.rs SESSION_REPLAY_IDENTITY_PERMISSIONS"],
    ),
    (
        "Having a named person recorded takes more than changing the application's settings.",
        AllBut(&[
            "ProjectMember",
            "RumMember",
            "SettingsAdmin",
            "SettingsMember",
        ]),
        &["ou-analytics-api/src/session_replay/access.rs SESSION_REPLAY_TARGET_PERMISSIONS"],
    ),
    (
        "The records of a finding carry its masked samples, which a viewer does not read.",
        AllBut(&["SecurityViewer"]),
        &["ou-domain-platform/src/security_data/data_sources_and_guards.rs DS_OCCURRENCES"],
    ),
    (
        "The permission left out changes what a key may do, not the key.",
        AllBut(&["EditProjectApiKeyPermissions"]),
        &["ou-domain-core/src/users/api_keys.rs reset_api_key"],
    ),
    (
        "It pages or reminds somebody else.",
        AllBut(&["OnCallMember", "ProjectMember"]),
        &["ou-domain-incidents/src/oncall_api/mod.rs ACT_ON_MEMBER_PERMS"],
    ),
    (
        "The permission left out reaches the overrides of its holder's teams, not every one.",
        AllBut(&["ManageTeamOnCallDutyPolicyUserOverride"]),
        &["ou-domain-incidents/src/oncall_api/mod.rs OVERRIDE_UPDATE_PERMS"],
    ),
    (
        "It is asked only of a server without a database, which none that is installed is.",
        AllBut(&[
            "ManageTeamOnCallDutyPolicyUserOverride",
            "OnCallAdmin",
            "OnCallMember",
            "ProjectMember",
        ]),
        &["ou-domain-incidents/src/oncall_api/mod.rs OVERRIDE_WRITE_PERMS"],
    ),
    (
        "How a connection to a meeting provider is set up, not the calls held through it.",
        AllBut(&[
            "AlertAdmin",
            "AlertMember",
            "AlertViewer",
            "IncidentAdmin",
            "IncidentMember",
            "IncidentViewer",
            "ProjectMember",
            "Viewer",
        ]),
        &["ou-domain-platform/src/dashboards_integrations/workspaces/mod.rs ZOOM_TRANSCRIPT_RECONNECT"],
    ),
    (
        "What AI coding tools did in the project: for those who work with its code and services.",
        AllBut(&[
            "SettingsAdmin",
            "SettingsMember",
            "SettingsViewer",
            "Viewer",
        ]),
        &["ou-mcp/src/server.rs MCP_EVENTS_READ_PERMISSIONS"],
    ),
    (
        "Who is told what AI coding tools did is up to those who work with the project's code.",
        AllBut(&["SettingsAdmin", "SettingsMember"]),
        &["ou-mcp/src/server.rs MCP_WEBHOOKS_WRITE_PERMISSIONS"],
    ),
    (
        "What is private to some people is shown to the project's owners and admins besides.",
        NoTable,
        &[
            "ou-ai/src/code_task/fix_runs.rs CONTENT_READERS",
            "ou-ai/src/code_task/routes.rs LOG_CONTENT_READERS",
            "ou-ai/src/telemetry_read_scope.rs COMPANY_AI_CHAT_READERS",
            "ou-analytics-api/src/read_scope.rs LLM_CONVERSATION_ADMIN_PERMISSIONS",
            "ou-db-pg/src/record_privacy.rs PRIVATE_RECORD_BYPASS_PERMISSIONS",
            "ou-domain-core/src/monitors_probes/groups_probes_captures.rs probe_recent_problems",
            "ou-domain-incidents/src/incidents_api/who_was_told.rs who_was_told_response",
            "ou-domain-incidents/src/state_timeline.rs should_bypass_record_privacy",
        ],
    ),
    (
        "What the project's owners and admins do for everybody in it.",
        NoTable,
        &[
            "ou-ai/src/ask_ai_ratings.rs ASK_AI_RATINGS_PERMISSIONS",
            "ou-analytics-api/src/audit_log_access/mod.rs OWNER_AND_ADMIN",
            "ou-domain-core/src/welcome_checklist.rs WELCOME_CHECKLIST_SET_UP_PERMISSIONS",
            "ou-domain-incidents/src/hooks/postmortem_hooks.rs is_comment_moderator",
            "ou-model-hooks/src/team_owned_rules.rs ACTING_ON_EVERY_TEAM_OWNED_RULE",
        ],
    ),
    (
        "A decision about security that takes more than changing the record it is made on.",
        NoTable,
        &[
            "ou-domain-platform/src/security_data_hooks/security_block.rs SECURITY_BLOCK_ADMIN_PERMISSIONS",
            "ou-model-hooks/src/security_playbook.rs TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS",
        ],
    ),
    (
        "It says whom a message goes to, not who may do something.",
        NoTable,
        &[
            "ou-domain-core/src/cloud_tags/notifier.rs recipients",
            "ou-domain-platform/src/security_case_ai_weekly_digest.rs DIGEST_PERMISSIONS",
            "ou-notifications/src/workspace_broken_state.rs TOLD_PERMISSIONS",
        ],
    ),
    (
        "What holds for a role or a permission itself, whatever the table.",
        NoTable,
        &[
            "ou-app/src/data_migration_domain/pre17_access_billing/permissions_and_invites.rs TELEMETRY_METRICS_INPUT_PERMS",
            "ou-db-pg/src/grant_ceiling.rs NOT_COVERED_BY_PROJECT_ADMIN",
            "ou-db-pg/src/grant_ceiling.rs PERMISSIONS_NEVER_IN_A_CUSTOM_ROLE",
            "ou-db-pg/src/metadata.rs SCOPE_EXEMPT_PERMISSIONS",
            "ou-model-hooks/src/custom_role_sync/hooks.rs BUILT_IN_ROLE_PERMISSIONS",
            "ou-workflow/src/api/mod.rs WORKFLOW_RUN_ONLY_PERMISSIONS",
        ],
    ),
    (
        "Guides and Setup Health are in no table.",
        NoTable,
        &[
            "ou-ai/src/ask_ai/tools.rs PROJECT_READERS",
            "ou-ai/src/ask_ai/tools.rs SETUP_HEALTH_READERS",
            "ou-ai/src/evidence_for_viewer.rs PROJECT_READERS",
            "ou-ai/src/evidence_for_viewer.rs SETUP_HEALTH_READERS",
        ],
    ),
    (
        "Lists that the server asks in another place, repeated for the blocks that count in them.",
        NoTable,
        &["ou-db-pg/src/access_lists.rs LISTS_OF_THE_SERVER"],
    ),
    (
        "It takes a permission made for this alone, which no table asks.",
        NoTable,
        &[
            "ou-domain-core/src/hooks/invited_phone.rs MANAGE_METHODS",
            "ou-domain-core/src/monitors_probes/mod.rs PACKET_CAPTURE_DOWNLOAD_PERMISSIONS",
            "ou-domain-core/src/users/two_factor_notifications.rs ADMIN_METHOD_MANAGE_PERMISSIONS",
            "ou-ee/src/pg_billing.rs PAYMENT_METHOD_SET_DEFAULT_PERMISSIONS",
            "ou-ee/src/pg_billing.rs PROJECT_INVOICE_PAY_PERMISSIONS",
        ],
    ),
    (
        "A role runs the runbooks its grant reaches, a permission every one: a list for each.",
        NoTable,
        &[
            "ou-model-hooks/src/runbook_access.rs RUNBOOK_RUN_ROLE_PERMISSIONS",
            "ou-model-hooks/src/runbook_access.rs RUNBOOK_RUN_GRANULAR_PERMISSIONS",
            "ou-model-hooks/src/runbook_access.rs RUNBOOK_ADVANCE_GRANULAR_PERMISSIONS",
        ],
    ),
];

/// What OneUptime gives by itself, to everybody or to every key, and the wildcards that reach
/// every operational resource: none of them is a table's own.
const NOT_A_TABLES_OWN: [&str; 12] = [
    "AuthenticatedRequest",
    "CreateAllOperationalResources",
    "CurrentUser",
    "CustomerSupport",
    "DeleteAllOperationalResources",
    "EditAllOperationalResources",
    "ProjectApiKey",
    "ProjectUser",
    "Public",
    "ReadAllOperationalResources",
    "UnAuthorizedSsoUser",
    "User",
];

/// Whether a permission is a role - `ProjectMember`, `CodeAdmin` - and not one right, such as
/// `EditCodeRepository` or `AddProjectMember`.
fn is_role(name: &str) -> bool {
    let is_a_right = [
        "Add", "Create", "Delete", "Edit", "Invite", "Manage", "Read",
    ]
    .iter()
    .any(|verb| name.starts_with(verb));
    !is_a_right
        && ["Owner", "Admin", "Member", "Viewer"]
            .iter()
            .any(|level| name.ends_with(level))
}

/// The names that can be a table's own.
fn own_names<'a>(names: impl IntoIterator<Item = &'a str>) -> BTreeSet<&'a str> {
    names
        .into_iter()
        .filter(|name| !NOT_A_TABLES_OWN.contains(name))
        .collect()
}

/// Every list a table gives, by what it is called: `CodeRepository.create`. What a project's
/// settings ask, each setting says itself: `Project.retentionInDays.update`.
fn lists_of_the_tables() -> Result<HashMap<String, BTreeSet<&'static str>>, Box<dyn Error>> {
    type Lists = [(&'static str, &'static [&'static str]); 4];
    let mut tables: Vec<(&str, Lists)> = Vec::new();
    for table in pg_tables() {
        tables.push((
            table.table_name,
            [
                ("create", table.create_permissions()),
                ("read", table.read_permissions()),
                ("update", table.update_permissions()),
                ("delete", table.delete_permissions()),
            ],
        ));
    }
    for table in ch_tables() {
        tables.push((
            table.table_name,
            [
                ("create", table.create_permissions()),
                ("read", table.read_permissions()),
                ("update", table.update_permissions()),
                ("delete", table.delete_permissions()),
            ],
        ));
    }
    let mut lists: HashMap<String, BTreeSet<&'static str>> = HashMap::new();
    for (table, operations) in tables {
        for (operation, names) in operations {
            lists.insert(
                format!("{table}.{operation}"),
                own_names(names.iter().copied()),
            );
        }
    }
    let project = find_pg_table("Project").ok_or("Project is no table")?;
    for column in project.columns() {
        for (operation, names) in [
            ("read", column.read_permissions()),
            ("update", column.update_permissions()),
        ] {
            lists.insert(
                format!("Project.{}.{operation}", column.name),
                own_names(names.iter().copied()),
            );
        }
    }
    lists.retain(|_, names| !names.is_empty());
    Ok(lists)
}

/// The strings between a `[` and its `]`, where there is nothing else: `"A", "B"`, or
/// `("A", "Title"), ("B", "Title")`, of which the first of each pair counts.
fn strings_in_brackets(after: &str) -> Option<Vec<&str>> {
    let is_between = |c: char| c.is_whitespace() || c == ',';
    let mut rest = after;
    let mut found = Vec::new();
    loop {
        rest = rest.trim_start_matches(is_between);
        if let Some(comment) = rest.strip_prefix("//") {
            rest = comment.split_once('\n')?.1;
            continue;
        }
        if rest.starts_with(']') {
            return Some(found);
        }
        let pair = rest.strip_prefix('(');
        let string = pair.unwrap_or(rest).trim_start().strip_prefix('"')?;
        let (name, after_name) = string.split_once('"')?;
        found.push(name);
        rest = after_name;
        if pair.is_some() {
            let title = rest.trim_start_matches(is_between).strip_prefix('"')?;
            let (_, after_title) = title.split_once('"')?;
            rest = after_title
                .trim_start_matches(is_between)
                .strip_prefix(')')?;
        }
    }
}

/// The constant or the function that text ending here is in.
fn name_before(text: &str) -> &str {
    ["const ", "static ", "fn "]
        .iter()
        .filter_map(|word| {
            text.rmatch_indices(word)
                .find(|&(at, _)| at == 0 || text[..at].ends_with([' ', '\n', '(']))
                .map(|(at, _)| at + word.len())
        })
        .max()
        .map(|at| {
            let end = text[at..].find(|c: char| !c.is_alphanumeric() && c != '_');
            &text[at..end.map_or(text.len(), |end| at + end)]
        })
        .unwrap_or_default()
}

/// The lists of permission names in a source: what each is in, and its names.
fn lists_in(source: &str, permissions: &HashSet<&str>) -> Vec<(String, BTreeSet<String>)> {
    let code = without_tests(source);
    code.match_indices('[')
        .filter_map(|(at, _)| Some((at, strings_in_brackets(&code[at + 1..])?)))
        .filter(|(_, names)| names.iter().all(|name| permissions.contains(name)))
        .map(|(at, names)| {
            let own = own_names(names).into_iter().map(str::to_string).collect();
            (name_before(&code[..at]).to_string(), own)
        })
        .filter(|(_, names): &(String, BTreeSet<String>)| !names.is_empty())
        .collect()
}

/// Whom the table a list stands for lets in and the list does not, by the name of that table's
/// list; or why no table can be told.
///
/// A list stands for the tables whose own permissions it names. A permission more than one
/// table asks stands for the one that is nearest.
fn left_out(
    names: &BTreeSet<String>,
    tables: &HashMap<String, BTreeSet<&'static str>>,
) -> Result<Vec<(String, BTreeSet<&'static str>)>, String> {
    let rights: Vec<&String> = names.iter().filter(|name| !is_role(name)).collect();
    if rights.is_empty() {
        return Err("it names roles alone".to_string());
    }
    let mut missing = Vec::new();
    for right in rights {
        let nearest = tables
            .iter()
            .filter(|(_, asked)| asked.contains(right.as_str()))
            .map(|(table, asked)| {
                let missing: BTreeSet<&str> = asked
                    .iter()
                    .copied()
                    .filter(|name| !names.contains(*name))
                    .collect();
                (missing.len(), table.clone(), missing)
            })
            .min()
            .ok_or_else(|| format!("no table asks {right}"))?;
        if nearest.0 > 0 {
            missing.push((nearest.1, nearest.2));
        }
    }
    Ok(missing)
}

/// What is wrong with a list, given what it says of itself, if anything is.
fn problem_of(
    names: &BTreeSet<String>,
    says: Option<Says>,
    tables: &HashMap<String, BTreeSet<&'static str>>,
) -> Option<String> {
    if let Some(Is(table)) = says {
        let Some(asked) = tables.get(table) else {
            return Some(format!("{table} is no table's list"));
        };
        let differ = !asked.iter().copied().eq(names.iter().map(String::as_str));
        return differ.then(|| format!("{table} is {asked:?}, and it is {names:?}"));
    }
    match (left_out(names, tables), says) {
        (Ok(missing), None) if missing.is_empty() => None,
        (Ok(missing), Some(AllBut(some))) => {
            let all: BTreeSet<&str> = missing
                .iter()
                .flat_map(|(_, names)| names)
                .copied()
                .collect();
            let said: BTreeSet<&str> = some.iter().copied().collect();
            (all != said).then(|| format!("it leaves out {all:?}, and says it leaves out {said:?}"))
        }
        (Ok(missing), Some(NoTable)) if !missing.is_empty() => None,
        (Err(_), Some(NoTable)) => None,
        (Ok(missing), says) => {
            let lacks: Vec<String> = missing
                .iter()
                .map(|(table, names)| format!("{names:?}, whom {table} lets in"))
                .collect();
            Some(if lacks.is_empty() {
                format!("it holds its table's list, and is said to be {says:?}")
            } else {
                format!("it lacks {}", lacks.join(" and "))
            })
        }
        (Err(why), _) => Some(why),
    }
}

#[test]
fn a_list_of_permissions_lets_in_everybody_its_table_lets_in() -> TestResult {
    let permissions: HashSet<&str> = permission_titles().iter().map(|&(name, _)| name).collect();
    let tables = lists_of_the_tables()?;
    let own: HashMap<&str, Says> = OF_ITS_OWN
        .iter()
        .flat_map(|&(_, says, lists)| lists.iter().map(move |&list| (list, says)))
        .collect();
    let mut problems = Vec::new();
    let mut lists = 0;
    for (file, path) in &server_files()? {
        for (list, names) in lists_in(&std::fs::read_to_string(path)?, &permissions) {
            lists += 1;
            let list = format!("{file} {list}");
            let says = own.get(list.as_str()).copied();
            if let Some(problem) = problem_of(&names, says, &tables) {
                problems.push(format!("{list}: {problem}."));
            }
        }
    }
    assert!(lists > 50, "only {lists} lists were found");
    assert!(
        problems.is_empty(),
        "Ask the table instead of a list (`ModelPermissions::names`), add who is missing, or say \
         in OF_ITS_OWN why the list is another:\n{}",
        problems.join("\n")
    );
    Ok(())
}

/// Where the lists stand that no table has, for the blocks that count in them.
const LISTS_FOR_BLOCKS: &str = "ou-db-pg/src/access_lists.rs";

/// Lists that are not among them, and why none is needed: the file, from its crate on, and the
/// constant.
const WITHOUT_A_BLOCK: &[(&str, &[&str])] = &[
    (
        "It tells nobody more of a session than the list of sessions, which has lists of its own.",
        &[
            "ou-analytics-api/src/session_replay/access.rs SESSION_REPLAY_RESOLVE_PERMISSIONS",
            "ou-analytics-api/src/session_replay/access.rs SESSION_REPLAY_SUMMARY_PERMISSIONS",
        ],
    ),
    (
        "Nobody is asked for one of these: it is what Project Admin leaves out.",
        &["ou-db-pg/src/grant_ceiling.rs NOT_COVERED_BY_PROJECT_ADMIN"],
    ),
];

/// A role, and a right that stands in a list with it.
type Pair = (String, String);

/// Every role of a list with every right of it.
fn pairs_of<'a>(names: impl IntoIterator<Item = &'a str>) -> BTreeSet<Pair> {
    let (roles, rights): (Vec<&str>, Vec<&str>) =
        own_names(names).into_iter().partition(|name| is_role(name));
    let with_each_right = |role: &str| -> Vec<Pair> {
        let pair = |right: &&str| (role.to_string(), right.to_string());
        rights.iter().map(pair).collect()
    };
    roles.into_iter().flat_map(with_each_right).collect()
}

/// The pairs of every list a table asks, for itself, a column or a relation of it.
fn pairs_of_the_tables() -> BTreeSet<Pair> {
    let mut lists: Vec<&[&str]> = Vec::new();
    for table in pg_tables() {
        lists.extend([table.create_permissions(), table.read_permissions()]);
        lists.extend([table.update_permissions(), table.delete_permissions()]);
        for column in table.columns() {
            lists.extend([column.create_permissions(), column.read_permissions()]);
            lists.push(column.update_permissions());
        }
        for relation in table.relations() {
            lists.extend([relation.create_permissions(), relation.read_permissions()]);
            lists.push(relation.update_permissions());
        }
    }
    for table in ch_tables() {
        lists.extend([table.create_permissions(), table.read_permissions()]);
        lists.extend([table.update_permissions(), table.delete_permissions()]);
        for column in table.columns() {
            lists.extend([column.create_permissions(), column.read_permissions()]);
            lists.push(column.update_permissions());
        }
    }
    // The same list is one in memory, whatever asks it.
    lists.sort_unstable_by_key(|list| (list.as_ptr(), list.len()));
    lists.dedup_by_key(|list| (list.as_ptr(), list.len()));
    let of_each = |list: &[&'static str]| pairs_of(list.iter().copied());
    lists.into_iter().flat_map(of_each).collect()
}

/// The pairs of a list that stand together in no list of `known`.
fn unknown_pairs(names: &BTreeSet<String>, known: &BTreeSet<Pair>) -> Vec<String> {
    let pairs = pairs_of(names.iter().map(String::as_str));
    let unknown = pairs.difference(known);
    unknown
        .map(|(role, right)| format!("{role} and {right}"))
        .collect()
}

#[test]
fn a_block_counts_in_every_list_that_the_server_asks() -> TestResult {
    let permissions: HashSet<&str> = permission_titles().iter().map(|&(name, _)| name).collect();
    let mut known = pairs_of_the_tables();
    let mut lists: Vec<(String, BTreeSet<String>)> = Vec::new();
    for (file, path) in &server_files()? {
        for (list, names) in lists_in(&std::fs::read_to_string(path)?, &permissions) {
            if file == LISTS_FOR_BLOCKS {
                known.extend(pairs_of(names.iter().map(String::as_str)));
            } else {
                lists.push((format!("{file} {list}"), names));
            }
        }
    }
    let mut excused: BTreeSet<&str> = WITHOUT_A_BLOCK
        .iter()
        .flat_map(|(_, lists)| lists.iter().copied())
        .collect();
    let mut problems = Vec::new();
    for (list, names) in &lists {
        let unknown = unknown_pairs(names, &known);
        if !unknown.is_empty() && !excused.remove(list.as_str()) {
            problems.push(format!("{list}: {}.", unknown.join(", ")));
        }
    }
    assert!(
        problems.is_empty(),
        "No table has these roles and permissions in one list, so nobody knows that a block on the \
         permission takes a part of the role, and somebody who has the block hands the role on. Add \
         the list to {LISTS_FOR_BLOCKS}, or say in WITHOUT_A_BLOCK why none is needed:\n{}",
        problems.join("\n")
    );
    assert!(excused.is_empty(), "No longer needed: {excused:?}");
    Ok(())
}

#[test]
fn a_list_that_a_block_does_not_know_is_named() {
    let known = pairs_of_the_tables();
    let list = |names: &[&str]| names.iter().map(ToString::to_string).collect();
    // Every role of a table's own list stands there with the permission, in this order or another.
    let of_a_table = list(&["EditProjectMonitorStatus", "MonitorAdmin", "ProjectOwner"]);
    assert_eq!(unknown_pairs(&of_a_table, &known), Vec::<String>::new());
    let of_its_own = list(&["DeleteProject", "MonitorViewer", "ProjectOwner"]);
    assert_eq!(
        unknown_pairs(&of_its_own, &known),
        ["MonitorViewer and DeleteProject"]
    );
}

#[test]
fn a_list_that_leaves_out_a_role_of_its_table_is_named() -> TestResult {
    let tables = lists_of_the_tables()?;
    let permissions: HashSet<&str> = permission_titles().iter().map(|&(name, _)| name).collect();
    let source = r#"
/// Who may add a code repository.
const CREATE_REPOSITORIES: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin", // and more
    "ProjectMember",
    "SettingsAdmin",
    "SettingsMember",
    "CreateCodeRepository",
];

pub(crate) fn may_connect(props: &Props) -> bool {
    holds_any_of(props, &["ProjectOwner", "ProjectAdmin"]) || props.words == ["Not", "these"]
}

static READERS: [(&str, &str); 1] = [("ReadCodeRepository", "Read Code Repository")];

#[cfg(test)]
mod tests {
    const IN_A_TEST: &[&str] = &["EditAlert"];
}
"#;
    let found = lists_in(source, &permissions);
    let named: Vec<&str> = found.iter().map(|(list, _)| list.as_str()).collect();
    assert_eq!(named, ["CREATE_REPOSITORIES", "may_connect", "READERS"]);

    let (_, create) = &found[0];
    assert_eq!(
        problem_of(create, None, &tables).as_deref(),
        Some("it lacks {\"CodeAdmin\", \"CodeMember\"}, whom CodeRepository.create lets in")
    );
    assert_eq!(
        problem_of(create, Some(AllBut(&["CodeAdmin", "CodeMember"])), &tables),
        None
    );
    // The next role added to the table is not among those the list said it leaves out.
    assert_eq!(
        problem_of(create, Some(AllBut(&["CodeAdmin"])), &tables).as_deref(),
        Some(
            "it leaves out {\"CodeAdmin\", \"CodeMember\"}, and says it leaves out {\"CodeAdmin\"}"
        )
    );
    let mut whole = create.clone();
    whole.extend(["CodeAdmin", "CodeMember"].map(str::to_string));
    assert_eq!(problem_of(&whole, None, &tables), None);
    assert!(problem_of(&whole, Some(AllBut(&["CodeAdmin"])), &tables).is_some());

    // Roles alone say which list they are, or that they are none.
    let (_, roles) = &found[1];
    assert_eq!(
        problem_of(roles, None, &tables).as_deref(),
        Some("it names roles alone")
    );
    assert_eq!(problem_of(roles, Some(NoTable), &tables), None);
    assert_eq!(
        problem_of(roles, Some(Is("ExternalMcpServer.update")), &tables),
        None
    );
    assert!(problem_of(roles, Some(Is("CloudConnection.update")), &tables).is_some());
    Ok(())
}
