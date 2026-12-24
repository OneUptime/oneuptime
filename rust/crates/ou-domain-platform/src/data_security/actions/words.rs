//! Words, cards, page URLs and always-ask refusals for Data Security's Ask AI actions
//! (Node's `Types/AI/AIDataSecurityActionWords.ts`, `Types/AI/AIAlwaysAskChanges.ts`,
//! `Server/Utils/DataSecurity/DataSecurityPages.ts` and `DataSecurityActionShared.ts` at
//! `9d77202ce4e`).

use ou_ai::setup_actions::cards::{ActionCard, LinePart};
use ou_ai::setup_actions::words::{PluralTemplate, Sentence, SentenceValue};
use serde_json::{Map, Value};
use uuid::Uuid;

/// How the refusal of a change that asks in every mode begins (`ASKS_IN_EVERY_MODE_REFUSAL_PREFIX`).
pub const ASKS_IN_EVERY_MODE_REFUSAL_PREFIX: &str =
    "Not done: OneUptime asks a person before this, in every mode.";

/// The most names one card line lists before it says how many more there are (`MAX_NAMES_ON_A_CARD`).
pub const MAX_NAMES_ON_A_CARD: usize = 5;

/// Card titles (`AI_DATA_SECURITY_ACTION_TITLES`).
pub mod titles {
    pub const SCRUB_FINDING: &str = "Scrub {{dataType}} at {{location}} in {{store}}";
    pub const SCRUB_FINDING_UNNAMED: &str = "Scrub a finding in telemetry";
    pub const CONFIRM_FINDING: &str = "Confirm {{dataType}} at {{location}} in {{store}}";
    pub const MARK_FINDING_NOT_SENSITIVE: &str =
        "Mark {{dataType}} at {{location}} in {{store}} as not sensitive";
    pub const JUDGE_FINDING_UNNAMED: &str = "Decide on a data security finding";
    pub const ACCEPT_RISK: &str = "Accept the risk of {{issue}} until {{until}}";
    pub const MARK_NOT_AN_ISSUE: &str = "Mark {{issue}} as not an issue";
    pub const REOPEN_ISSUE: &str = "Reopen {{issue}}";
    pub const ASSIGN_ISSUE: &str = "Assign {{issue}} to {{assignee}}";
    pub const UNASSIGN_ISSUE: &str = "Leave {{issue}} with nobody assigned";
    pub const CHANGE_ISSUE_UNNAMED: &str = "Change a data security issue";
    pub const CHANGE_OWNERS: &str = "Change the owners of {{store}}";
    pub const CHANGE_OWNERS_UNNAMED: &str = "Change a data store's owners";
    pub const SAVE_RESIDENCY_RULE: &str = "Save residency rule {{name}}";
    pub const SAVE_OWNER_RULE: &str = "Save owner rule {{name}}";
    pub const SAVE_LABEL_RULE: &str = "Save label rule {{name}}";
    pub const SAVE_RULE_UNNAMED: &str = "Save a data security rule";
    pub const BLOCK_PUBLIC_ACCESS: &str = "Block public access to {{store}}";
    pub const REVOKE_SHARING: &str = "Revoke the sharing of {{store}}";
    pub const TURN_ON_VERSIONING: &str = "Turn on versioning for {{store}}";
    pub const TURN_ON_SOFT_DELETE: &str = "Turn on soft delete for {{store}}";
    pub const TURN_OFF_OBJECT_ACLS: &str = "Turn off object ACLs for {{store}}";
    pub const TURN_ON_UNIFORM_ACCESS: &str = "Turn on uniform access for {{store}}";
    pub const REQUIRE_SECURE_TRANSFER: &str = "Require secure transfer for {{store}}";
    pub const TURN_ON_POINT_IN_TIME_RECOVERY: &str = "Turn on point-in-time recovery for {{store}}";
    pub const RESPOND_UNNAMED: &str = "Change a data store through its cloud";
    pub const FIX_WITH_AI: &str = "Ask OneUptime AI to fix {{issue}} in code";
    pub const FIX_WITH_AI_UNNAMED: &str = "Ask OneUptime AI to fix a data security issue in code";
    pub const APPROVE_PROPOSAL: &str = "Approve OneUptime AI's proposal: {{title}}";
    pub const DISMISS_PROPOSAL: &str = "Dismiss OneUptime AI's proposal: {{title}}";
    pub const DECIDE_PROPOSAL_UNNAMED: &str = "Decide on a proposal of OneUptime AI's";
}

/// What changes (`AI_DATA_SECURITY_ACTION_CHANGES`).
pub mod changes {
    pub const SCRUB_RULE: &str = "Adds the scrub rule {{rule}}: it hides {{dataType}} at {{location}} in {{store}} as new data arrives.";
    pub const SCRUB_HASHES: &str = "Adds the scrub rule {{rule}}: it replaces {{dataType}} at {{location}} in {{store}} with a hash as new data arrives, so it can still be matched but not read.";
    pub const SCRUB_PROVEN: &str = "Tested on the records it was found in: it hides it in each of them, and changes nothing else.";
    pub const SCRUB_NOT_PROVEN: &str = "It hides only this kind of data at this place, and leaves the rest of each record as it is.";
    pub const CONFIRM_FINDING: &str = "The finding counts as {{dataType}} for certain: the store's sensitivity and its issues count it, and OneUptime stops asking about it.";
    pub const NOT_SENSITIVE_FINDING: &str =
        "The finding is marked not sensitive, with your reason: {{reason}}";
    pub const ACCEPT_RISK: &str = "The issue is accepted until {{until}}, and opens again then if its check still fails. Your reason: {{reason}}";
    pub const NOT_AN_ISSUE_WITH_REASON: &str =
        "The issue is marked not an issue, and stays closed. Your reason: {{reason}}";
    pub const NOT_AN_ISSUE: &str = "The issue is marked not an issue. It stays closed.";
    pub const REOPEN_ISSUE: &str = "The issue is open again and counts again. If its check passes now, it resolves on its own.";
    pub const ASSIGN_ISSUE: &str = "{{assignee}} is the one working on the issue. Nobody is notified, and nobody can read more than before.";
    pub const UNASSIGN_ISSUE: &str = "Nobody is assigned to the issue.";
    pub const OWNERS_ADDED: &str =
        "{{owners}} become owners of the store: each new issue on it is emailed to them.";
    pub const OWNERS_REMOVED: &str =
        "{{owners}} stop being owners of the store: its new issues are no longer emailed to them.";
    pub const RESIDENCY_RULE: &str = "{{categories}} may be kept only in {{regions}}.";
    pub const RESIDENCY_RULE_FOR_COUNTRIES: &str =
        "{{categories}} about people in {{countries}} may be kept only in {{regions}}.";
    pub const RESIDENCY_ISSUES_OPEN: &str =
        "Each store that breaks it gets an issue at the next check.";
    pub const OWNER_RULE: &str =
        "{{owners}} become the owners of every store that matches: {{conditions}}";
    pub const LABEL_RULE: &str =
        "Every store that matches gets the labels {{labels}}: {{conditions}}";
    pub const RULE_APPLIES_TO_NEW_STORES: &str = "It applies to every store found from now on.";
    pub const RULE_APPLIED_TO_STORES_TODAY: &str =
        "It is applied now to the stores it matches today, and to every store found from now on.";
    pub const BLOCK_PUBLIC_ACCESS_S3: &str = "Turns on the bucket's four Block Public Access settings, so nobody on the internet can read it. No object is changed.";
    pub const BLOCK_PUBLIC_ACCESS_AZURE: &str = "Turns off anonymous blob access on the storage account, so no container is readable by anyone on the internet. No blob is changed.";
    pub const BLOCK_PUBLIC_ACCESS_GCP: &str = "Enforces public access prevention on the bucket, so nobody on the internet can read it. No object is changed.";
    pub const REVOKE_SHARING_SNAPSHOT: &str = "Stops sharing the snapshot with everyone, and with any account outside the ones this project has connected. The snapshot itself is not changed.";
    pub const REVOKE_SHARING_SNAPSHOTS: &str = "Stops sharing every manual snapshot of it with everyone, and with any account outside the ones this project has connected. No snapshot or database is changed.";
    pub const TURN_ON_VERSIONING: &str = "Turns on versioning for the bucket, so an object that is overwritten or deleted can be restored from its earlier version. No object is changed.";
    pub const TURN_ON_SOFT_DELETE: &str = "Turns on soft delete for the storage account's blobs and containers, for 14 days: a deleted blob or container can be restored in that time. No blob is changed.";
    pub const TURN_OFF_OBJECT_ACLS: &str = "Sets the bucket's Object Ownership to Bucket owner enforced: object ACLs no longer grant access, and the bucket's policy alone decides who reads it. No object is changed.";
    pub const TURN_ON_UNIFORM_ACCESS: &str = "Turns on uniform bucket-level access: object ACLs no longer grant access, and the bucket's IAM policy alone decides who reads it. No object is changed.";
    pub const REQUIRE_SECURE_TRANSFER: &str = "Turns on Secure transfer required, and sets the minimum TLS version to 1.2: the storage account then takes HTTPS only, with TLS 1.2 or later. No blob is changed.";
    pub const TURN_ON_POINT_IN_TIME_RECOVERY: &str = "Turns on point-in-time recovery for the table, so it can be restored to any second of the last 35 days. No item is changed.";
    pub const CHECKED_AGAIN_RIGHT_AFTER: &str = "OneUptime does this through the store's cloud connection and checks the store again right after: the issue resolves on its own once its check passes.";
    pub const FIX_PULL_REQUEST: &str = "OneUptime AI writes the smallest change that fixes it and opens a pull request in {{repository}}.";
    pub const FIX_PULL_REQUEST_FOR_SERVICE: &str = "OneUptime AI opens one pull request in {{repository}} that fixes every telemetry leak of {{service}} at once.";
    pub const FIX_PULL_REQUEST_IN_STORE_REPOSITORY: &str = "OneUptime AI writes the smallest change that fixes it and opens a pull request in the repository connected under Code that holds its code.";
    pub const FIX_NOTHING_MERGED: &str =
        "Nothing is merged or deployed: someone reviews the pull request and merges it.";
    pub const APPROVE_PROPOSAL: &str =
        "Makes the change OneUptime AI proposed, with your permissions: {{change}}";
    pub const DISMISS_PROPOSAL: &str = "Turns the proposal down. It stays on the record, and OneUptime AI does not propose the same change again.";
    pub const DISMISS_PROPOSAL_WITH_REASON: &str = "Turns the proposal down. It stays on the record, and OneUptime AI does not propose the same change again. Your reason: {{reason}}";
}

/// Plural change sentences (`AI_DATA_SECURITY_ACTION_PLURAL_CHANGES`).
pub mod plural_changes {
    use super::PluralTemplate;

    pub const ALSO_SIMILAR_FINDINGS: PluralTemplate = PluralTemplate {
        one: "The same decision, with the same reason, for {{count}} finding like it: {{findings}}",
        other:
            "The same decision, with the same reason, for {{count}} findings like it: {{findings}}",
    };
    pub const RULE_MATCHES_STORES: PluralTemplate = PluralTemplate {
        one: "It matches {{count}} store today: {{stores}}",
        other: "It matches {{count}} stores today: {{stores}}",
    };
    pub const RESIDENCY_BREAKING_STORES: PluralTemplate = PluralTemplate {
        one: "{{count}} store would break it: {{stores}}",
        other: "{{count}} stores would break it: {{stores}}",
    };
    pub const RULE_MATCHES_NO_STORE: PluralTemplate = PluralTemplate {
        one: "It matches no store you can see today.",
        other: "It matches no store you can see today.",
    };
    pub const FIXES_ISSUES: PluralTemplate = PluralTemplate {
        one: "It fixes {{count}} issue.",
        other: "It fixes {{count}} issues.",
    };
}

/// What stops working (`AI_DATA_SECURITY_ACTION_STOPS_WORKING`).
pub mod stops_working {
    pub const SCRUB_READERS: &str = "{{readers}} read {{location}}: they will see it hidden.";
    pub const SCRUB_READERS_UNKNOWN: &str = "OneUptime could not check what reads {{location}}: a monitor or a dashboard that does will see it hidden.";
    pub const NOT_SENSITIVE_STOPS_COUNTING: &str = "The finding stops counting: the store's sensitivity and its issues no longer count it, and an issue that rested only on it resolves.";
    pub const ACCEPT_STOPS_COUNTING: &str = "The issue stops counting until then: it leaves the open issues, the store's risk and the compliance scores, and its open alert resolves.";
    pub const NOT_AN_ISSUE_STOPS_COUNTING: &str = "The issue stops counting for good: it leaves the open issues, the store's risk and the compliance scores, and its open alert resolves.";
    pub const OWNERS_STOP_BEING_TOLD: &str =
        "{{owners}} are no longer told about the store's new issues.";
    pub const LABELS_CHANGE_WHO_READS: &str = "A team whose permissions are limited to {{labels}} can then read these stores and their issues.";
    pub const BLOCK_PUBLIC_ACCESS_S3: &str =
        "Anything that reads it publicly - a website, a download link - stops working.";
    pub const BLOCK_PUBLIC_ACCESS_AZURE: &str =
        "Anything that reads it without a key stops working.";
    pub const BLOCK_PUBLIC_ACCESS_GCP: &str = "Anything that reads it publicly stops working.";
    pub const REVOKE_SHARING: &str =
        "An account outside the ones this project has connected can no longer restore it.";
    pub const TURN_OFF_OBJECT_ACLS: &str = "Anything that is given access through an ACL - another account, a public link - stops working.";
    pub const TURN_ON_UNIFORM_ACCESS: &str = "Anything that is given access through an ACL stops working, and after 90 days uniform access cannot be turned off again.";
    pub const REQUIRE_SECURE_TRANSFER: &str =
        "Anything that connects over HTTP, or with older TLS, stops working.";
}

/// What it costs (`AI_DATA_SECURITY_ACTION_COSTS`).
pub mod costs {
    pub const VERSIONING: &str =
        "Earlier versions are kept, and billed by the cloud, until a lifecycle rule removes them.";
    pub const SOFT_DELETE: &str =
        "Deleted data is kept, and billed by the cloud, for those 14 days.";
    pub const POINT_IN_TIME_RECOVERY: &str =
        "AWS bills point-in-time recovery by the table's size.";
    pub const ONEUPTIME_AI: &str =
        "It uses OneUptime AI: it counts toward the project's AI credits and daily limits.";
}

/// Why an action asks in every mode (`AI_DATA_SECURITY_ACTION_ASKS_BECAUSE`).
pub mod asks_because {
    pub const SCRUB_IS_READ: &str = "Asks first in every mode: something reads what it hides.";
    pub const SCRUB_NOT_CHECKED: &str =
        "Asks first in every mode: OneUptime could not check what reads what it hides.";
    pub const CONFIRM_CAN_PAGE: &str = "Asks first in every mode: this project pages someone for a Critical issue, and confirming a finding can open one.";
    pub const NOT_SENSITIVE: &str = "Asks first in every mode: it stops a finding counting.";
    pub const ACCEPT_RISK: &str = "Asks first in every mode: it stops an issue counting.";
    pub const NOT_AN_ISSUE: &str = "Asks first in every mode: it stops an issue counting for good.";
    pub const OWNERS: &str =
        "Asks first in every mode: it changes who is told about the store's issues.";
    pub const RULE: &str =
        "Asks first in every mode: you see what your words became before anything is saved.";
    pub const RESPOND: &str = "Asks first in every mode: it changes the store in its cloud, and what reads it may stop working.";
    pub const PROPOSAL: &str =
        "Asks first in every mode: OneUptime AI proposed it, and a person decides.";
}

/// Extra scrub sentences (`AI_DATA_SECURITY_SCRUB_SENTENCES` / `PLURAL`).
pub mod scrub_words {
    use super::PluralTemplate;

    pub const ALREADY_HIDDEN: &str = "The scrub rule {{rule}} hides it already: nothing new is added, and the finding is marked scrubbed.";
    pub const SECURITY_EVENTS_LOSES: &str =
        "Security Events reads it to tell who an attack or a sign-in came from, and loses that.";
    pub const HIDDEN_READERS: PluralTemplate = PluralTemplate {
        one: "{{count}} more that you cannot open reads {{location}} too.",
        other: "{{count}} more that you cannot open read {{location}} too.",
    };
}

/// What a card under the answer is about (`AI_DATA_SECURITY_CARD_KINDS`).
pub mod card_kinds {
    pub const DATA_STORE: &str = "Data store";
    pub const DATA_SECURITY_ISSUE: &str = "Data security issue";
    pub const DATA_SECURITY_RULE: &str = "Data security rule";
    pub const DATA_SECURITY_PROPOSAL: &str = "OneUptime AI proposal";
}

/// What a card under the answer says happened (`AI_DATA_SECURITY_CARD_LINES` / `PLURAL`).
pub mod card_lines {
    use super::PluralTemplate;

    pub const SCRUBBED: &str = "Scrub rule {{rule}} hides it from now on";
    pub const FINDING_CONFIRMED: &str = "Confirmed: it counts";
    pub const FINDING_NOT_SENSITIVE: &str = "Marked not sensitive: it stops counting";
    pub const ISSUE_ACCEPTED: &str = "Accepted until {{until}}";
    pub const ISSUE_NOT_AN_ISSUE: &str = "Marked not an issue";
    pub const ISSUE_REOPENED: &str = "Open again";
    pub const ISSUE_ASSIGNED: &str = "Assigned to {{assignee}}";
    pub const ISSUE_UNASSIGNED: &str = "Nobody assigned";
    pub const OWNERS_CHANGED: &str = "Owners changed";
    pub const RULE_SAVED: &str = "Saved and on";
    pub const CHANGED_IN_CLOUD: &str = "Changed through its cloud connection";
    pub const ALREADY_SO_IN_CLOUD: &str = "Already so: nothing changed";
    pub const FIX_STARTED: &str = "OneUptime AI is writing the pull request";
    pub const FIX_NOT_STARTED: &str = "Not started yet";
    pub const PROPOSAL_APPLIED: &str = "Approved and made";
    pub const PROPOSAL_WAITS_FOR_SECOND_APPROVAL: &str =
        "Approved once: it waits for a second person";
    pub const PROPOSAL_DISMISSED: &str = "Dismissed";
    pub const ALSO_FOR_SIMILAR: PluralTemplate = PluralTemplate {
        one: "Also decided for {{count}} finding like it",
        other: "Also decided for {{count}} findings like it",
    };
}

/// The words of a link under the answer (`AI_DATA_SECURITY_CITATIONS`, `AI_TOOL_CITATIONS`).
mod citations {
    pub(super) const DATA_STORE: &str = "Data store {{name}}";
    pub(super) const DATA_SECURITY_ISSUE: &str = "Data security issue: {{title}}";
    pub(super) const RULE_DRAFT: &str = "Rule drafted from your words: {{name}}";
    pub(super) const RULE: &str = "Data security rule {{name}}";
    pub(super) const PROPOSALS: &str = "OneUptime AI's proposals - {{count}} found";
    pub(super) const PROPOSAL: &str = "OneUptime AI's proposal {{title}}";
}

/// The link to a store.
pub fn data_store_citation(name: &str) -> Sentence {
    Sentence::of(
        citations::DATA_STORE,
        vec![("name", SentenceValue::Text(name.to_string()))],
    )
}

/// The link to an issue.
pub fn issue_citation(title: &str) -> Sentence {
    Sentence::of(
        citations::DATA_SECURITY_ISSUE,
        vec![("title", SentenceValue::Text(title.to_string()))],
    )
}

/// The link to the rules a draft would join.
pub fn rule_draft_citation(name: &str) -> Sentence {
    Sentence::of(
        citations::RULE_DRAFT,
        vec![("name", SentenceValue::Text(quoted(name)))],
    )
}

/// The link to the rules a saved one is among.
pub fn rule_citation(name: &str) -> Sentence {
    Sentence::of(
        citations::RULE,
        vec![("name", SentenceValue::Text(quoted(name)))],
    )
}

/// The link to what OneUptime AI proposes, with how many were found.
pub fn proposals_citation(count: usize) -> Sentence {
    Sentence::of(
        citations::PROPOSALS,
        vec![("count", SentenceValue::Figure(count as i64))],
    )
}

/// The link to one proposal's page.
pub fn proposal_citation(title: &str) -> Sentence {
    Sentence::of(
        citations::PROPOSAL,
        vec![("title", SentenceValue::Text(quoted(title)))],
    )
}

/// The card a change leaves under the answer: what it is about, by name, what happened to it,
/// and the page its button opens.
pub fn result_card(
    title: &'static str,
    heading: &str,
    kind: &'static str,
    line: Vec<Sentence>,
    link: Option<&CitationTarget>,
) -> ActionCard {
    ActionCard {
        title,
        heading: heading.to_string(),
        kind,
        line: line.into_iter().map(LinePart::Sentence).collect(),
        facts: None,
        link: link.map(CitationTarget::to_json),
        test_page: None,
    }
}

/// Terms & sub-templates.
pub const TERM_PERSONAL_DATA: &str = "Personal data";
pub const TERM_EVERY_STORE: &str = "every store";
pub const TEMPLATE_NAME: &str = "{{name}}";
pub const TEMPLATE_RESOURCE_BY_NAME: &str = "{{kind}} {{name}}";
pub const TEMPLATE_STORE_IN_REGION: &str = "{{store}} in {{region}}";
pub const TEMPLATE_FINDING_AT_PLACE: &str = "{{location}} in {{store}}";
pub const TEMPLATE_ISSUE_ON_STORE: &str = "{{issue}} on {{store}}";
pub const TEMPLATE_RULE_NAME_MATCHES: &str = "its name matches {{pattern}}";
pub const TEMPLATE_RULE_DESCRIPTION_MATCHES: &str = "its description matches {{pattern}}";
pub const TEMPLATE_RULE_CLOUD_TAG_MATCHES: &str = "a cloud tag matches {{pattern}}";
pub const TEMPLATE_RULE_HAS_LABELS: &str = "it has the labels {{labels}}";

/// Reader kind display terms (`AI_DATA_SECURITY_READER_KIND_TERMS`).
pub fn reader_kind_term(kind: &str) -> &'static str {
    match kind {
        "Monitor" => "Monitor",
        "Dashboard" => "Dashboard",
        "SavedView" => "Saved view",
        "RecordingRule" => "Recording rule",
        "ServiceLevelObjective" => "SLO",
        _ => "Resource",
    }
}

/// Data in a sentence: in quotes, as JSON writes it (`quoted`).
pub fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| format!("\"{text}\""))
}

/// Names as a list a sentence takes, each in quotes (`quotedList`).
pub fn quoted_list(names: &[String]) -> SentenceValue {
    SentenceValue::List(
        names
            .iter()
            .map(|name| {
                Sentence::of(
                    TEMPLATE_NAME,
                    vec![("name", SentenceValue::Text(quoted(name)))],
                )
            })
            .collect(),
    )
}

/// Names as a list, as written (`plainList`).
pub fn plain_list(names: &[String]) -> SentenceValue {
    SentenceValue::List(
        names
            .iter()
            .map(|name| {
                Sentence::of(
                    TEMPLATE_NAME,
                    vec![("name", SentenceValue::Text(name.clone()))],
                )
            })
            .collect(),
    )
}

/// One resource by kind and quoted name (`AI_ACTION_RESOURCE_BY_NAME`).
pub fn resource_by_name(kind: &'static str, name: &str) -> Sentence {
    Sentence::of(
        TEMPLATE_RESOURCE_BY_NAME,
        vec![
            ("kind", SentenceValue::Term(kind)),
            ("name", SentenceValue::Text(quoted(name))),
        ],
    )
}

/// An issue by its quoted title on its quoted store, which each language says its own way; the
/// title alone where the person may not read the store.
pub fn issue_on_store(issue_title: &str, store_name: Option<&str>) -> SentenceValue {
    match store_name.filter(|name| !name.is_empty()) {
        Some(store) => SentenceValue::List(vec![Sentence::of(
            TEMPLATE_ISSUE_ON_STORE,
            vec![
                ("issue", SentenceValue::Text(quoted(issue_title))),
                ("store", SentenceValue::Text(quoted(store))),
            ],
        )]),
        None => SentenceValue::Text(quoted(issue_title)),
    }
}

/// A finding by its quoted location in its quoted store (`AI_DATA_SECURITY_FINDING_AT_PLACE`).
pub fn finding_at_place(location: &str, store_name: &str) -> Sentence {
    Sentence::of(
        TEMPLATE_FINDING_AT_PLACE,
        vec![
            ("location", SentenceValue::Text(quoted(location))),
            ("store", SentenceValue::Text(quoted(store_name))),
        ],
    )
}

/// A store in a region (`AI_DATA_SECURITY_STORE_IN_REGION`).
pub fn store_in_region(store_name: &str, region: &str) -> Sentence {
    Sentence::of(
        TEMPLATE_STORE_IN_REGION,
        vec![
            ("store", SentenceValue::Text(quoted(store_name))),
            ("region", SentenceValue::Text(quoted(region))),
        ],
    )
}

/// Dashboard page citation target (`AIChatCitationTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationTarget {
    /// Target type (`DataStoreView`, `DataSecurityIssueView`, `DashboardPage`).
    pub target_type: String,
    /// Target parameters.
    pub params: Map<String, Value>,
}

impl CitationTarget {
    /// Serializes to `{ type, params }`.
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "type": self.target_type,
            "params": Value::Object(self.params.clone()),
        })
    }

    /// `DataStoreView` target.
    pub fn data_store(store_id: Uuid) -> Self {
        let mut params = Map::new();
        params.insert(
            "dataStoreId".to_string(),
            Value::String(store_id.to_string()),
        );
        Self {
            target_type: "DataStoreView".to_string(),
            params,
        }
    }

    /// `DataSecurityIssueView` target.
    pub fn data_security_issue(issue_id: Uuid) -> Self {
        let mut params = Map::new();
        params.insert(
            "dataSecurityIssueId".to_string(),
            Value::String(issue_id.to_string()),
        );
        Self {
            target_type: "DataSecurityIssueView".to_string(),
            params,
        }
    }

    /// `DashboardPage` target (`getDataSecurityPageTarget`).
    pub fn dashboard_page(path: impl Into<String>, title: impl Into<String>) -> Self {
        let mut params = Map::new();
        params.insert("path".to_string(), Value::String(path.into()));
        params.insert("title".to_string(), Value::String(title.into()));
        Self {
            target_type: "DashboardPage".to_string(),
            params,
        }
    }

    /// Store findings (`/inside`) page.
    pub fn store_findings(store_id: Uuid) -> Self {
        Self::dashboard_page(
            format!("/dashboard/:projectId/data-security/stores/{store_id}/inside"),
            "Data Store",
        )
    }

    /// Store owners (`/owners`) page.
    pub fn store_owners(store_id: Uuid) -> Self {
        Self::dashboard_page(
            format!("/dashboard/:projectId/data-security/stores/{store_id}/owners"),
            "Owners",
        )
    }

    /// The page of every store.
    pub fn data_stores_page() -> Self {
        Self::dashboard_page("/dashboard/:projectId/data-security/stores", "Data Stores")
    }

    /// Data Security > AI page.
    pub fn ai_page() -> Self {
        Self::dashboard_page("/dashboard/:projectId/data-security/ai", "AI")
    }

    /// Data Security > Settings > Data Types page.
    pub fn data_types_page() -> Self {
        Self::dashboard_page(
            "/dashboard/:projectId/data-security/settings/data-types",
            "Data Types",
        )
    }

    /// Data Security > Settings > Residency page.
    pub fn residency_rules_page() -> Self {
        Self::dashboard_page(
            "/dashboard/:projectId/data-security/settings/residency",
            "Residency",
        )
    }

    /// Data Security > Settings > Owner Rules page.
    pub fn owner_rules_page() -> Self {
        Self::dashboard_page(
            "/dashboard/:projectId/data-security/settings/owner-rules",
            "Owner Rules",
        )
    }

    /// Data Security > Settings > Label Rules page.
    pub fn label_rules_page() -> Self {
        Self::dashboard_page(
            "/dashboard/:projectId/data-security/settings/label-rules",
            "Label Rules",
        )
    }
}

/// Resolves a citation target to a full Dashboard URL (`getDataSecurityPageUrl`).
pub fn data_security_page_url(
    dashboard_url: &str,
    project_id: Uuid,
    target: Option<&CitationTarget>,
) -> Option<String> {
    let target = target?;
    let param_str = |key: &str| target.params.get(key).and_then(Value::as_str);
    let with_id = |template: &str, id: Option<&str>| -> Option<String> {
        let id = id?;
        (id.len() == 36 && Uuid::parse_str(id).is_ok()).then(|| template.replace(":id", id))
    };
    let path = match target.target_type.as_str() {
        "DataStoreView" => with_id(
            "/dashboard/:projectId/data-security/stores/:id",
            param_str("dataStoreId"),
        ),
        "DataSecurityIssueView" => with_id(
            "/dashboard/:projectId/data-security/issues/:id",
            param_str("dataSecurityIssueId"),
        ),
        "DashboardPage" => param_str("path").map(str::to_string),
        _ => None,
    }?;
    if !path.starts_with("/dashboard/:projectId/") {
        return None;
    }
    let dashboard = dashboard_url.trim_end_matches('/');
    let suffix = path
        .strip_prefix("/dashboard")
        .unwrap_or(&path)
        .replace(":projectId", &project_id.to_string());
    Some(format!("{dashboard}{suffix}"))
}

/// Why an action that asks in every mode is refused outside Ask AI (`getAsksInEveryModeRefusal`).
pub fn asks_in_every_mode_refusal(
    action: &str,
    reason: Option<&str>,
    page_url: Option<&str>,
) -> String {
    let reason_part = match reason.filter(|r| !r.is_empty()) {
        Some(r) => format!(" {r}"),
        None => String::new(),
    };
    let where_part = match page_url {
        Some(url) => format!(
            " Do it in OneUptime, on {url}, with the page's own button or with Ask AI there, which shows the change on a card for the person to approve."
        ),
        None => " Do it in OneUptime, with Data Security's own button or with Ask AI, which shows the change on a card for the person to approve.".to_string(),
    };
    format!(
        "{ASKS_IN_EVERY_MODE_REFUSAL_PREFIX}{reason_part} An MCP client shows no card OneUptime can wait on, so {action} is not run here.{where_part}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_url_resolves_targets_and_refuses_bad_paths() {
        let project = Uuid::from_u128(0x1037_8000_0000_4000_8000_0000_0000_0001);
        let store = Uuid::from_u128(0x1037_8000_0000_4000_8000_0000_0000_0002);
        let issue = Uuid::from_u128(0x1037_8000_0000_4000_8000_0000_0000_0003);
        let base = "https://oneuptime.example/dashboard/";

        assert_eq!(
            data_security_page_url(base, project, Some(&CitationTarget::data_store(store))),
            Some(format!(
                "https://oneuptime.example/dashboard/{project}/data-security/stores/{store}"
            ))
        );
        assert_eq!(
            data_security_page_url(
                base,
                project,
                Some(&CitationTarget::data_security_issue(issue))
            ),
            Some(format!(
                "https://oneuptime.example/dashboard/{project}/data-security/issues/{issue}"
            ))
        );
        assert_eq!(
            data_security_page_url(base, project, Some(&CitationTarget::ai_page())),
            Some(format!(
                "https://oneuptime.example/dashboard/{project}/data-security/ai"
            ))
        );
        assert_eq!(
            data_security_page_url(
                base,
                project,
                Some(&CitationTarget::dashboard_page("/other/path", "Bad"))
            ),
            None
        );
    }

    #[test]
    fn always_ask_refusal_matches_node_verbatim() {
        let msg = asks_in_every_mode_refusal(
            "respond_on_data_store",
            Some(asks_because::RESPOND),
            Some("https://oneuptime.example/dashboard/p/data-security/stores/s"),
        );
        assert_eq!(
            msg,
            "Not done: OneUptime asks a person before this, in every mode. Asks first in every mode: it changes the store in its cloud, and what reads it may stop working. An MCP client shows no card OneUptime can wait on, so respond_on_data_store is not run here. Do it in OneUptime, on https://oneuptime.example/dashboard/p/data-security/stores/s, with the page's own button or with Ask AI there, which shows the change on a card for the person to approve."
        );

        let no_url = asks_in_every_mode_refusal("set_data_store_owners", None, None);
        assert_eq!(
            no_url,
            "Not done: OneUptime asks a person before this, in every mode. An MCP client shows no card OneUptime can wait on, so set_data_store_owners is not run here. Do it in OneUptime, with Data Security's own button or with Ask AI, which shows the change on a card for the person to approve."
        );
    }
}
