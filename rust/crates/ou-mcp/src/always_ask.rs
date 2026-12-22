//! What OneUptime asks a person before in every mode, held against every write an agent sends
//! (`AIAlwaysAskChanges.ts`, `AlwaysAskWrites.ts`).
//!
//! Ask AI asks a person on a card before some changes in every mode, Auto-run included: a Data
//! Security risk accepted, a finding marked not sensitive, a containment step that runs with
//! nobody's approval. An MCP client has no card to show, and text an attacker can write could
//! talk an agent into any of them. Most are a plain write of a record, so each is written here as
//! the writes that make it: the record, the kind of write, and which of the values it writes,
//! against what the record holds now, make the change. Such a write is refused before anything is
//! done, with why, and the page in OneUptime where the person makes it. Any other write of the
//! same records goes on: an issue assigned or reopened, a rule renamed, a step that waits.
//!
//! The list and its words are Common's; `RustAlwaysAskGuard.test.ts` fails when they differ.

use serde_json::{Map, Value};

use crate::catalog::McpOperation;

/// How the refusal of a write OneUptime asks a person about, in every mode, begins
/// (`ASKS_IN_EVERY_MODE_REFUSAL_PREFIX`): the tool handler reads it to tell the agent not to
/// retry, nor to make the change another way.
pub const ASKS_IN_EVERY_MODE_REFUSAL_PREFIX: &str =
    "Not done: OneUptime asks a person before this, in every mode.";

/// What the agent is told to do after that refusal (`ASKS_IN_EVERY_MODE_SUGGESTION`).
pub const ASKS_IN_EVERY_MODE_SUGGESTION: &str = "Do not retry this tool, and do not make the same change another way. Tell the person it needs their approval in OneUptime, and give them the page the error names: its own button, or Ask AI there, shows them the change first.";

/// What holds for a change that is asked about only in some projects or for some records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlwaysAskCondition {
    /// The project's Data Security raises an alert or declares an incident for a Critical issue.
    CriticalIssuesPage,
    /// Something reads what a scrub would hide. Nothing here reads that, so it always asks.
    SomethingReadsWhatItHides,
}

impl AlwaysAskCondition {
    /// As `AlwaysAskCondition` spells it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CriticalIssuesPage => "CriticalIssuesPage",
            Self::SomethingReadsWhatItHides => "SomethingReadsWhatItHides",
        }
    }
}

/// The page in OneUptime where the person makes the change (`AlwaysAskPage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlwaysAskPage {
    /// An issue's page, by the issue.
    DataSecurityIssue,
    /// The findings of a store, by the finding's store.
    DataStoreFindings,
    /// A store's Owners page, by the store.
    DataStoreOwners,
    /// A store's Settings page, by the store.
    DataStoreSettings,
    /// Data Security > Settings > Residency.
    ResidencyRules,
    /// Data Security > Settings > Owner Rules.
    OwnerRules,
    /// Data Security > Settings > Label Rules.
    LabelRules,
    /// Data Security > Settings > Data Types.
    DataTypes,
    /// Data Security > AI, where OneUptime AI's proposals wait.
    DataSecurityAi,
    /// A security playbook's page, by the playbook; the playbooks for a new one.
    SecurityPlaybook,
    /// Project Settings > Labels.
    Labels,
    /// A host's AI Agent page, by the host.
    HostAiAgent,
}

impl AlwaysAskPage {
    /// As `AlwaysAskPage` spells it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DataSecurityIssue => "DataSecurityIssue",
            Self::DataStoreFindings => "DataStoreFindings",
            Self::DataStoreOwners => "DataStoreOwners",
            Self::DataStoreSettings => "DataStoreSettings",
            Self::ResidencyRules => "ResidencyRules",
            Self::OwnerRules => "OwnerRules",
            Self::LabelRules => "LabelRules",
            Self::DataTypes => "DataTypes",
            Self::DataSecurityAi => "DataSecurityAi",
            Self::SecurityPlaybook => "SecurityPlaybook",
            Self::Labels => "Labels",
            Self::HostAiAgent => "HostAiAgent",
        }
    }

    /// Whether it is one of a store's pages.
    pub const fn is_of_a_store(self) -> bool {
        matches!(
            self,
            Self::DataStoreFindings | Self::DataStoreOwners | Self::DataStoreSettings
        )
    }

    /// Its path in the project's dashboard (`getAlwaysAskPageTarget`), by the record written and
    /// the store it is about; `None` where the one it needs is not known.
    pub fn path(self, record_id: Option<&str>, data_store_id: Option<&str>) -> Option<String> {
        let store =
            |page: &str| data_store_id.map(|id| format!("data-security/stores/{id}/{page}"));
        match self {
            Self::DataSecurityIssue => record_id.map(|id| format!("data-security/issues/{id}")),
            Self::DataStoreFindings => store("inside"),
            Self::DataStoreOwners => store("owners"),
            Self::DataStoreSettings => store("settings"),
            Self::ResidencyRules => Some("data-security/settings/residency".to_string()),
            Self::OwnerRules => Some("data-security/settings/owner-rules".to_string()),
            Self::LabelRules => Some("data-security/settings/label-rules".to_string()),
            Self::DataTypes => Some("data-security/settings/data-types".to_string()),
            Self::DataSecurityAi => Some("data-security/ai".to_string()),
            Self::SecurityPlaybook => Some(match record_id {
                Some(id) => format!("security-events/playbooks/{id}"),
                None => "security-events/playbooks".to_string(),
            }),
            Self::Labels => Some("settings/labels".to_string()),
            Self::HostAiAgent => Some(match record_id {
                Some(id) => format!("host/{id}/ai/agent"),
                None => "host".to_string(),
            }),
        }
    }
}

/// A record's columns, as a write sends them or as the record holds them.
pub type Columns = Map<String, Value>;

/// Whether a write makes the change: the columns it writes, and the record as it is now - empty
/// for a create, `None` when it could not be read, which never means the write is safe.
type MakesIt = fn(&Columns, Option<&Columns>) -> bool;

/// One record's writes that make a change (`AlwaysAskRecordWrite`).
#[derive(Debug)]
pub struct AlwaysAskRecordWrite {
    /// The record, by its table.
    pub table_name: &'static str,
    /// The kinds of write.
    pub writes: &'static [McpOperation],
    /// The columns whose values make it, when only some do. A delete names none: it takes them
    /// all, so what the record holds is what makes it.
    pub columns: &'static [&'static str],
    /// The record's columns the write is compared with, as they are now.
    pub compares_with: &'static [&'static str],
    makes_it: Option<MakesIt>,
    /// The write, in words.
    pub written: &'static str,
    /// Where the person makes it.
    pub page: AlwaysAskPage,
}

/// A change OneUptime asks a person before in every mode (`AlwaysAskChange`).
#[derive(Debug)]
pub struct AlwaysAskChange {
    /// What a person calls it.
    pub name: &'static str,
    /// The product whose page the person makes it on.
    pub product: &'static str,
    /// Whether an action of Ask AI's makes it too, behind its card.
    pub by_ask_ai: bool,
    /// Where it is asked; everywhere, when `None`.
    pub only_when: Option<AlwaysAskCondition>,
    /// Why it asks.
    pub asks_because: &'static str,
    /// The writes that make it; none for a change made outside OneUptime.
    pub records: &'static [AlwaysAskRecordWrite],
}

/// A change a write makes, and which of its record's writes it is.
#[derive(Debug, Clone, Copy)]
pub struct AlwaysAskWriteFound {
    /// The change.
    pub change: &'static AlwaysAskChange,
    /// The write of it.
    pub record: &'static AlwaysAskRecordWrite,
}

const CREATE: &[McpOperation] = &[McpOperation::Create];
const UPDATE: &[McpOperation] = &[McpOperation::Update];
const DELETE: &[McpOperation] = &[McpOperation::Delete];
const CREATE_OR_UPDATE: &[McpOperation] = &[McpOperation::Create, McpOperation::Update];
const ANY_WRITE: &[McpOperation] = &[
    McpOperation::Create,
    McpOperation::Update,
    McpOperation::Delete,
];

const DATA_SECURITY: &str = "Data Security";

/// What a residency rule says: the data it covers, whose, and where it may live.
const RESIDENCY_RULE_TERMS: &[&str] = &[
    "dataCategories",
    "subjectCountries",
    "allowedRegions",
    "isEnabled",
];

/// What an owner rule says: the stores it matches, their owners, and whether they are told.
const OWNER_RULE_TERMS: &[&str] = &[
    "matchLabels",
    "nameRegexPattern",
    "descriptionRegexPattern",
    "cloudTagPattern",
    "ownerUsers",
    "ownerTeams",
    "notifyOwners",
    "isEnabled",
];

/// What a label rule says: the stores it matches and the labels they get.
const LABEL_RULE_TERMS: &[&str] = &[
    "matchLabels",
    "nameRegexPattern",
    "descriptionRegexPattern",
    "cloudTagPattern",
    "labelsToAdd",
    "isEnabled",
];

/// What puts a playbook's steps to work on more cases, after its steps themselves.
const PLAYBOOK_COLUMNS: &[&str] = &[
    "steps",
    "trigger",
    "minimumSecurityCasePriority",
    "minimumSecurityCasePriorityId",
    "detectionSource",
    "detectionRuleIds",
    "isEnabled",
];

/// The Host columns that decide what OneUptime AI may change on the host without asking.
const HOST_AI_REMEDIATION_COLUMNS: &[&str] = &["aiRemediationMode", "aiCommandAllowlist"];

/// A write of `table_name` that makes a change whatever it writes.
const fn any_of(
    table_name: &'static str,
    writes: &'static [McpOperation],
    written: &'static str,
    page: AlwaysAskPage,
) -> AlwaysAskRecordWrite {
    AlwaysAskRecordWrite {
        table_name,
        writes,
        columns: &[],
        compares_with: &[],
        makes_it: None,
        written,
        page,
    }
}

/// Every change OneUptime asks a person before in every mode (`ALWAYS_ASK_CHANGES`).
pub const ALWAYS_ASK_CHANGES: &[AlwaysAskChange] = &[
    AlwaysAskChange {
        name: "Accept Risk",
        product: DATA_SECURITY,
        by_ask_ai: true,
        only_when: None,
        asks_because: "Asks first in every mode: it stops an issue counting.",
        records: &[AlwaysAskRecordWrite {
            columns: &["status"],
            makes_it: Some(|written, _| sets_issue_status(written, "accepted")),
            ..any_of(
                "DataSecurityIssue",
                UPDATE,
                "an update that sets status to \"Accepted\"",
                AlwaysAskPage::DataSecurityIssue,
            )
        }],
    },
    AlwaysAskChange {
        name: "Not an Issue",
        product: DATA_SECURITY,
        by_ask_ai: true,
        only_when: None,
        asks_because: "Asks first in every mode: it stops an issue counting for good.",
        records: &[AlwaysAskRecordWrite {
            columns: &["status"],
            makes_it: Some(|written, _| sets_issue_status(written, "not an issue")),
            ..any_of(
                "DataSecurityIssue",
                UPDATE,
                "an update that sets status to \"Not an issue\"",
                AlwaysAskPage::DataSecurityIssue,
            )
        }],
    },
    AlwaysAskChange {
        name: "Not Sensitive",
        product: DATA_SECURITY,
        by_ask_ai: true,
        only_when: None,
        asks_because: "Asks first in every mode: it stops a finding counting.",
        records: &[AlwaysAskRecordWrite {
            columns: &["isSuppressed"],
            makes_it: Some(|written, _| turns_on(written, "isSuppressed")),
            ..any_of(
                "DataStoreFinding",
                UPDATE,
                "an update that turns isSuppressed on",
                AlwaysAskPage::DataStoreFindings,
            )
        }],
    },
    AlwaysAskChange {
        name: "Confirm, in a project that pages someone for a Critical issue",
        product: DATA_SECURITY,
        by_ask_ai: true,
        only_when: Some(AlwaysAskCondition::CriticalIssuesPage),
        asks_because: "Asks first in every mode: this project pages someone for a Critical issue, and confirming a finding can open one.",
        records: &[AlwaysAskRecordWrite {
            columns: &["isConfirmed"],
            makes_it: Some(|written, _| turns_on(written, "isConfirmed")),
            ..any_of(
                "DataStoreFinding",
                UPDATE,
                "an update that turns isConfirmed on, where the project's Data Security raises an alert or declares an incident for a Critical issue",
                AlwaysAskPage::DataStoreFindings,
            )
        }],
    },
    AlwaysAskChange {
        name: "A store's owners",
        product: DATA_SECURITY,
        by_ask_ai: true,
        only_when: None,
        asks_because: "Asks first in every mode: it changes who is told about the store's issues.",
        records: &[
            any_of(
                "DataStoreOwnerUser",
                ANY_WRITE,
                "any create, update or delete",
                AlwaysAskPage::DataStoreOwners,
            ),
            any_of(
                "DataStoreOwnerTeam",
                ANY_WRITE,
                "any create, update or delete",
                AlwaysAskPage::DataStoreOwners,
            ),
        ],
    },
    AlwaysAskChange {
        name: "A rule saved",
        product: DATA_SECURITY,
        by_ask_ai: true,
        only_when: None,
        asks_because: "Asks first in every mode: you see what your words became before anything is saved.",
        records: &[
            any_of(
                "DataSecurityResidencyRule",
                CREATE,
                "a create",
                AlwaysAskPage::ResidencyRules,
            ),
            AlwaysAskRecordWrite {
                columns: RESIDENCY_RULE_TERMS,
                makes_it: Some(|written, _| saves_rule_terms(written, RESIDENCY_RULE_TERMS)),
                ..any_of(
                    "DataSecurityResidencyRule",
                    UPDATE,
                    "an update of dataCategories, subjectCountries or allowedRegions, or one that turns isEnabled on",
                    AlwaysAskPage::ResidencyRules,
                )
            },
            any_of(
                "DataStoreOwnerRule",
                CREATE,
                "a create",
                AlwaysAskPage::OwnerRules,
            ),
            AlwaysAskRecordWrite {
                columns: OWNER_RULE_TERMS,
                makes_it: Some(|written, _| saves_rule_terms(written, OWNER_RULE_TERMS)),
                ..any_of(
                    "DataStoreOwnerRule",
                    UPDATE,
                    "an update of the stores it matches, its owners or notifyOwners, or one that turns isEnabled on",
                    AlwaysAskPage::OwnerRules,
                )
            },
            any_of(
                "DataStoreLabelRule",
                CREATE,
                "a create",
                AlwaysAskPage::LabelRules,
            ),
            AlwaysAskRecordWrite {
                columns: LABEL_RULE_TERMS,
                makes_it: Some(|written, _| saves_rule_terms(written, LABEL_RULE_TERMS)),
                ..any_of(
                    "DataStoreLabelRule",
                    UPDATE,
                    "an update of the stores it matches or labelsToAdd, or one that turns isEnabled on",
                    AlwaysAskPage::LabelRules,
                )
            },
        ],
    },
    AlwaysAskChange {
        name: "A proposal decided",
        product: DATA_SECURITY,
        by_ask_ai: true,
        only_when: None,
        asks_because: "Asks first in every mode: OneUptime AI proposed it, and a person decides.",
        records: &[any_of(
            "DataSecurityAiProposal",
            ANY_WRITE,
            "any create, update or delete",
            AlwaysAskPage::DataSecurityAi,
        )],
    },
    AlwaysAskChange {
        name: "A data type turned off",
        product: DATA_SECURITY,
        by_ask_ai: true,
        only_when: None,
        asks_because: "Asks first in every mode: a scan that stops looking for a data type misses the real data that comes later.",
        records: &[AlwaysAskRecordWrite {
            columns: &["disabledDataTypeIds"],
            compares_with: &["disabledDataTypeIds"],
            makes_it: Some(|written, stored| {
                adds_to_list(written, stored, "disabledDataTypeIds", |held, entry| {
                    held.trim() == entry.trim()
                })
            }),
            ..any_of(
                "DataSecuritySetting",
                CREATE_OR_UPDATE,
                "a write of disabledDataTypeIds that adds a data type the setting does not turn off yet",
                AlwaysAskPage::DataTypes,
            )
        }],
    },
    AlwaysAskChange {
        name: "A place left out of a store's scans",
        product: DATA_SECURITY,
        by_ask_ai: true,
        only_when: None,
        asks_because: "Asks first in every mode: a scan that leaves a place out misses the real data that comes later.",
        records: &[AlwaysAskRecordWrite {
            columns: &["scanExclusions"],
            compares_with: &["scanExclusions"],
            makes_it: Some(|written, stored| {
                adds_to_list(written, stored, "scanExclusions", |held, entry| {
                    held.trim().to_lowercase() == entry.trim().to_lowercase()
                })
            }),
            ..any_of(
                "DataStore",
                CREATE_OR_UPDATE,
                "a write of scanExclusions that adds a place the store's scans do not leave out yet",
                AlwaysAskPage::DataStoreSettings,
            )
        }],
    },
    AlwaysAskChange {
        name: "A scrub something reads",
        product: DATA_SECURITY,
        by_ask_ai: true,
        only_when: Some(AlwaysAskCondition::SomethingReadsWhatItHides),
        asks_because: "Asks first in every mode: something reads what it hides.",
        records: &[
            any_of(
                "LogScrubRule",
                CREATE_OR_UPDATE,
                "a create or an update, since what reads what it hides is not checked here",
                AlwaysAskPage::DataStoreFindings,
            ),
            any_of(
                "TraceScrubRule",
                CREATE_OR_UPDATE,
                "a create or an update, since what reads what it hides is not checked here",
                AlwaysAskPage::DataStoreFindings,
            ),
        ],
    },
    AlwaysAskChange {
        name: "A response on a store",
        product: DATA_SECURITY,
        by_ask_ai: true,
        only_when: None,
        asks_because: "Asks first in every mode: it changes the store in its cloud, and what reads it may stop working.",
        // Made in the store's cloud, through its connection: no record's write makes it.
        records: &[],
    },
    AlwaysAskChange {
        name: "A playbook's containment or store response run with nobody's approval",
        product: "Security Events",
        by_ask_ai: false,
        only_when: None,
        asks_because: "Asks first in every mode: a containment step, or a response on a data store, waits for a person's approval in the playbook's run unless a person turns that off in OneUptime.",
        records: &[AlwaysAskRecordWrite {
            columns: PLAYBOOK_COLUMNS,
            compares_with: &["steps"],
            makes_it: Some(lets_a_guarded_step_run_unapproved),
            ..any_of(
                "SecurityPlaybook",
                CREATE_OR_UPDATE,
                "a write of steps that saves a containment step, or a response on a data store, without requiresApproval where the playbook did not hold it so, or a change of trigger, minimum priority, detection source or rules, or turning isEnabled on, for a playbook with such a step",
                AlwaysAskPage::SecurityPlaybook,
            )
        }],
    },
    AlwaysAskChange {
        name: "A label that says production renamed or deleted",
        product: "Project Settings",
        by_ask_ai: false,
        only_when: None,
        asks_because: "Asks first in every mode: a label whose name says production holds the cloud resources it is on back from off-hours schedules and from AI rules that act without asking.",
        records: &[
            AlwaysAskRecordWrite {
                columns: &["name"],
                compares_with: &["name"],
                makes_it: Some(lets_go_of_production),
                ..any_of(
                    "Label",
                    UPDATE,
                    "an update of name, of a label whose name says production (such as \"Production\", \"prod\" or \"env: live\"), to a name that does not",
                    AlwaysAskPage::Labels,
                )
            },
            AlwaysAskRecordWrite {
                columns: &["name"],
                compares_with: &["name"],
                makes_it: Some(lets_go_of_production),
                ..any_of(
                    "Label",
                    DELETE,
                    "a delete of a label whose name says production",
                    AlwaysAskPage::Labels,
                )
            },
        ],
    },
    AlwaysAskChange {
        name: "A host's AI remediation mode raised or allowlist widened",
        product: "Hosts",
        by_ask_ai: false,
        only_when: None,
        asks_because: "Asks first in every mode: raising a host's AI remediation mode or adding commands to its allowlist lets OneUptime AI run changes on that host with less human approval.",
        records: &[AlwaysAskRecordWrite {
            columns: HOST_AI_REMEDIATION_COLUMNS,
            compares_with: HOST_AI_REMEDIATION_COLUMNS,
            makes_it: Some(loosens_host_ai_remediation),
            ..any_of(
                "Host",
                UPDATE,
                "an update of aiRemediationMode that raises the mode (from Disabled, or to Automatic or BypassApproval), or of aiCommandAllowlist that adds a command pattern the host does not already allow",
                AlwaysAskPage::HostAiAgent,
            )
        }],
    },
];

/// Every change a write makes that asks a person first, those that ask wherever they are made
/// before those that ask only where something holds (`findAlwaysAskChanges`). `stored` is the
/// record as it is now: a create holds nothing, and an update or a delete whose record was not
/// read is judged as if it could make the change.
pub fn find_always_ask_changes(
    table_name: &str,
    write: McpOperation,
    written: &Columns,
    stored: Option<&Columns>,
) -> Vec<AlwaysAskWriteFound> {
    let nothing = Columns::new();
    let stored = if write == McpOperation::Create {
        Some(&nothing)
    } else {
        stored
    };
    let writes_a_column = |record: &AlwaysAskRecordWrite| {
        record.columns.is_empty()
            || write == McpOperation::Delete
            || record
                .columns
                .iter()
                .any(|column| written.contains_key(*column))
    };
    let mut found: Vec<AlwaysAskWriteFound> = changes_of_table(table_name)
        .filter(|each| {
            each.record.writes.contains(&write)
                && writes_a_column(each.record)
                && each
                    .record
                    .makes_it
                    .is_none_or(|makes_it| makes_it(written, stored))
        })
        .collect();
    found.sort_by_key(|each| each.change.only_when.is_some());
    found
}

/// The changes on one record's table, with each of its writes (`getAlwaysAskChangesOfTable`).
fn changes_of_table(table_name: &str) -> impl Iterator<Item = AlwaysAskWriteFound> + '_ {
    ALWAYS_ASK_CHANGES.iter().flat_map(move |change| {
        change
            .records
            .iter()
            .filter(move |record| record.table_name == table_name)
            .map(move |record| AlwaysAskWriteFound { change, record })
    })
}

/// The columns a table's changes compare a write with (`getComparedColumns`).
pub fn compared_columns(table_name: &str) -> Vec<&'static str> {
    let mut columns: Vec<&'static str> = changes_of_table(table_name)
        .flat_map(|each| each.record.compares_with.iter().copied())
        .collect();
    columns.sort_unstable();
    columns.dedup();
    columns
}

/// What a resource's tools refuse because a person is asked first
/// (`describeWritesThatAskAPerson`): each change by its name and the write that makes it. `None`
/// for a resource with none, as nearly every one is.
pub fn describe_writes_that_ask_a_person(table_name: &str) -> Option<String> {
    let changes: Vec<String> = changes_of_table(table_name)
        .map(|each| format!("{}: {}", each.change.name, each.record.written))
        .collect();
    (!changes.is_empty()).then(|| {
        format!(
            "OneUptime asks a person before these in every mode, so its tools refuse them and name the page in OneUptime where the person makes the change; do not retry one or make it another way. {}. Every other write is made as usual.",
            changes.join(". ")
        )
    })
}

/// Whether a project's Data Security pages someone for a Critical issue (`doCriticalIssuesPage`):
/// an alert raised, or an incident declared.
pub fn do_critical_issues_page(setting: &Columns) -> bool {
    turns_on(setting, "raiseAlertsForCriticalIssues")
        || turns_on(setting, "declareIncidentsForCriticalIssues")
}

/// Why `change` is refused where nobody can be asked, and where to make it
/// (`getAsksInEveryModeRefusal`). `action` is the tool the agent called.
pub fn asks_in_every_mode_refusal(
    change: &AlwaysAskChange,
    action: &str,
    page_url: Option<&str>,
) -> String {
    let product = change.product;
    // "Data Security's", and "Security Events'", "Project Settings'".
    let owned = if product.ends_with('s') {
        format!("{product}'")
    } else {
        format!("{product}'s")
    };
    let place = match page_url {
        Some(url) => format!("on {url}, with the page's"),
        None => format!("with {owned}"),
    };
    let there = if page_url.is_some() { " there" } else { "" };
    let how = if change.by_ask_ai {
        format!("{place} own button or with Ask AI{there}, which shows the change on a card for the person to approve.")
    } else {
        format!("{place} own controls: the person makes it there.")
    };
    let because = change.asks_because;
    format!("{ASKS_IN_EVERY_MODE_REFUSAL_PREFIX} {because} An MCP client shows no card OneUptime can wait on, so {action} is not run here. Do it in OneUptime, {how}")
}

/// The text of a value the API takes as a name: as it is, or inside `{ "_type", "value" }`.
fn text_of(value: &Value) -> Option<&str> {
    value
        .as_str()
        .or_else(|| value.get("value").and_then(Value::as_str))
}

fn sets_issue_status(written: &Columns, status: &str) -> bool {
    written
        .get("status")
        .and_then(text_of)
        .is_some_and(|text| text.trim().to_lowercase() == status)
}

/// Whether a write turns this switch on, as Postgres reads the value (`toStoredBoolean`): `true`,
/// the number 1, or text its boolean input takes for true, in any case and with C's white space
/// around it.
fn turns_on(written: &Columns, column: &str) -> bool {
    match written.get(column) {
        Some(Value::Bool(on)) => *on,
        Some(Value::Number(number)) => number.as_f64() == Some(1.0),
        Some(Value::String(text)) => {
            let word = text
                .trim_matches([' ', '\t', '\n', '\u{b}', '\u{c}', '\r'])
                .to_lowercase();
            matches!(
                word.as_str(),
                "t" | "tr" | "tru" | "true" | "y" | "ye" | "yes" | "on" | "1"
            )
        }
        _ => false,
    }
}

/// Whether an update of a rule saves it anew: it writes what the rule says (`savesRuleTerms`).
/// Turned off, a rule matches no store, so only turning one on saves it.
fn saves_rule_terms(written: &Columns, terms: &[&str]) -> bool {
    terms.iter().any(|column| {
        if *column == "isEnabled" {
            turns_on(written, column)
        } else {
            written.contains_key(*column)
        }
    })
}

/// Whether a write puts an entry in a list of the record that the record does not hold yet
/// (`addsToList`). A value that is no list, or a record that could not be read, cannot be judged,
/// so it is taken to add one.
fn adds_to_list(
    written: &Columns,
    stored: Option<&Columns>,
    column: &str,
    is_same: fn(&str, &str) -> bool,
) -> bool {
    let entries = match written.get(column) {
        None | Some(Value::Null) => return false,
        Some(Value::Array(entries)) => entries,
        Some(_) => return true,
    };
    if entries.is_empty() {
        return false;
    }
    let Some(stored) = stored else {
        return true;
    };
    let held: Vec<&str> = stored
        .get(column)
        .and_then(Value::as_array)
        .map(|held| held.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    entries.iter().any(|entry| match entry.as_str() {
        Some(entry) => !held.iter().any(|held| is_same(held, entry)),
        None => true,
    })
}

/// The modes a host's AI remediation has, from least to most autonomy
/// (`HOST_AI_REMEDIATION_MODES_BY_AUTONOMY`).
const HOST_MODES_BY_AUTONOMY: [&str; 4] =
    ["Disabled", "RequireApproval", "Automatic", "BypassApproval"];

/// Whether an update of a host lets OneUptime AI do more on it (`loosensHostAiRemediation`): the
/// mode moved up, or a command added to its allowlist. A host that could not be read is held to
/// the mode it would have turned off.
fn loosens_host_ai_remediation(written: &Columns, stored: Option<&Columns>) -> bool {
    let rank = |mode: &Value| {
        mode.as_str()
            .and_then(|mode| HOST_MODES_BY_AUTONOMY.iter().position(|&each| each == mode))
    };
    if let Some(mode) = written
        .get("aiRemediationMode")
        .filter(|mode| !mode.is_null())
    {
        let now = stored
            .and_then(|stored| stored.get("aiRemediationMode"))
            .and_then(rank)
            .unwrap_or(0);
        match rank(mode) {
            Some(next) if next <= now => {}
            _ => return true,
        }
    }
    adds_to_list(written, stored, "aiCommandAllowlist", |held, entry| {
        held.trim() == entry.trim()
    })
}

/// Whether a label's write lets go of the cloud resources its name holds back
/// (`letsGoOfProduction`): a rename of one whose name says production to a name that does not, or
/// its delete. A label that could not be read is taken to say production.
fn lets_go_of_production(written: &Columns, stored: Option<&Columns>) -> bool {
    let says_production = |label: &Columns| {
        label
            .get("name")
            .and_then(text_of)
            .is_some_and(does_label_say_production)
    };
    !says_production(written) && stored.is_none_or(says_production)
}

/// The words that say production (`CLOUD_PRODUCTION_WORDS`).
const PRODUCTION_WORDS: [&str; 4] = ["prod", "production", "prd", "live"];

/// The words that say not production (`CLOUD_NON_PRODUCTION_WORDS`).
const NON_PRODUCTION_WORDS: [&str; 39] = [
    "dev",
    "develop",
    "development",
    "devel",
    "test",
    "testing",
    "tst",
    "qa",
    "uat",
    "staging",
    "stage",
    "stg",
    "sandbox",
    "sbx",
    "demo",
    "preview",
    "nonprod",
    "nonproduction",
    "preprod",
    "preproduction",
    "perf",
    "performance",
    "load",
    "loadtest",
    "ci",
    "e2e",
    "lab",
    "playground",
    "experiment",
    "experimental",
    "integration",
    "int",
    "sit",
    "poc",
    "scratch",
    "temp",
    "ephemeral",
    "review",
    "training",
];

/// The keys of a tag or a label that name an environment (`CLOUD_ENVIRONMENT_TAG_KEYS`).
const ENVIRONMENT_KEYS: [&str; 10] = [
    "environment",
    "env",
    "stage",
    "tier",
    "appenv",
    "deploymentenvironment",
    "deploymentenvironmentname",
    "appenvironment",
    "environmentname",
    "envname",
];

/// A key or word as compared (`normalizeEnvironmentWord`): lower case, without "-", "_", "." or
/// white space.
fn normalized(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{feff}' && !matches!(c, '.' | '_' | '-'))
        .collect()
}

/// Whether a label's name says production (`doesLabelSayProduction`): a word of its own, or what
/// an environment is set to ("env: live").
fn does_label_say_production(name: &str) -> bool {
    if PRODUCTION_WORDS.contains(&normalized(name).as_str()) {
        return true;
    }
    let Some((key, value)) = name.split_once([':', '=']) else {
        return false;
    };
    if key.is_empty() || !ENVIRONMENT_KEYS.contains(&normalized(key).as_str()) {
        return false;
    }
    let whole = normalized(value);
    if PRODUCTION_WORDS.contains(&whole.as_str()) {
        return true;
    }
    !NON_PRODUCTION_WORDS.contains(&whole.as_str())
        && value
            .to_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| PRODUCTION_WORDS.contains(&word))
}

/// The playbook actions that wait for a person's approval unless someone turns that off
/// (`isStepGuardedByApproval`), each with whether it does when a step does not say: one that cuts
/// somebody or something off does (`isDisruptive`), a response on a data store does not.
const GUARDED_PLAYBOOK_ACTIONS: [(&str, bool); 12] = [
    ("Suspend Okta User", true),
    ("End Okta Sessions", true),
    ("Contain CrowdStrike Host", true),
    ("Isolate Defender Device", true),
    ("Quarantine NeuVector Workload", true),
    ("Disable Entra ID User", true),
    ("Sign Out Entra ID User", true),
    ("Suspend Google Workspace User", true),
    ("Sign Out Google Workspace User", true),
    ("Block Address", true),
    ("Block Data Store Public Access", false),
    ("Revoke Data Store Sharing", false),
];

/// A playbook's step that is guarded by an approval and runs with nobody's.
#[derive(PartialEq)]
struct UnapprovedStep {
    id: String,
    action: &'static str,
    config: Value,
}

/// The guarded steps of `value` that run with nobody's approval, as the playbook's service reads
/// its steps (`parseSecurityPlaybookSteps`); `None` for what it would refuse as no list of steps.
fn unapproved_steps(value: Option<&Value>) -> Option<Vec<UnapprovedStep>> {
    let parsed;
    let steps = match value {
        None | Some(Value::Null) => return Some(Vec::new()),
        Some(Value::String(text)) if text.trim().is_empty() => return Some(Vec::new()),
        Some(Value::String(text)) => {
            parsed = serde_json::from_str::<Value>(text).ok()?;
            match &parsed {
                Value::Null => return Some(Vec::new()),
                other => other.as_array()?,
            }
        }
        Some(other) => other.as_array()?,
    };
    let mut unapproved = Vec::new();
    for step in steps {
        step.get("action").and_then(Value::as_str)?;
        let guarded = GUARDED_PLAYBOOK_ACTIONS
            .iter()
            .find(|(action, _)| step["action"] == *action);
        let Some(&(action, waits_unless_told)) = guarded else {
            continue;
        };
        let waits = match step.get("requiresApproval") {
            Some(Value::Bool(requires)) => *requires,
            _ => waits_unless_told,
        };
        if !waits {
            unapproved.push(UnapprovedStep {
                id: step["id"].as_str().unwrap_or_default().trim().to_string(),
                action,
                config: step.get("config").cloned().unwrap_or(Value::Null),
            });
        }
    }
    Some(unapproved)
}

/// Whether a playbook's write lets a guarded step run with nobody's approval where it did not
/// before (`letsAGuardedStepRunUnapproved`): one saved so, new or changed - only a person in
/// OneUptime turns an approval off, and a step the record holds so already stays as they left it
/// - or, on a playbook with such a step, a change to when or whether it runs.
fn lets_a_guarded_step_run_unapproved(written: &Columns, stored: Option<&Columns>) -> bool {
    let held = stored.and_then(|stored| unapproved_steps(stored.get("steps")));
    let steps = match written.get("steps").filter(|steps| !steps.is_null()) {
        Some(steps) => {
            // Steps the playbook's service refuses are its to refuse.
            let Some(steps) = unapproved_steps(Some(steps)) else {
                return false;
            };
            let is_kept = |step: &UnapprovedStep| {
                !step.id.is_empty() && held.iter().flatten().any(|held| held == step)
            };
            if !steps.iter().all(is_kept) {
                return true;
            }
            Some(steps)
        }
        None => held,
    };
    let changes_reach = PLAYBOOK_COLUMNS.iter().any(|column| match *column {
        "steps" => false,
        // Turned off, a playbook runs nothing.
        "isEnabled" => turns_on(written, column),
        _ => written.contains_key(*column),
    });
    changes_reach && steps.is_none_or(|steps| !steps.is_empty())
}
