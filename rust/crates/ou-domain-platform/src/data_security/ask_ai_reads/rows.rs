//! The rows of the answers, each from an allow-list and from nothing else (the tool rows of
//! Node's `Server/Utils/AI/DataSecurity/DataSecurityAiInput.ts`): never a value of the
//! customer's data, nor a sample of one.
//!
//! What the customer's clouds, code or telemetry named is data, not words of OneUptime's: it is
//! held to one line and a length, and a row says where in it a text reads like instructions.

use super::{is_set, listed, related, text};
use crate::data_security::ai::check_commands::check_commands;
use crate::data_security::ai::check_texts::{check_description, CHECK_TEXTS};
use crate::data_security::ai::fix_request::remediation_key;
use crate::data_security::ai::input::{
    effective_sensitivity_of, fill_remediation_text, DataTypeNamer, Marks,
    MAX_FINDING_LOCATION_LENGTH, MAX_ISSUE_EVIDENCE_LENGTH, MAX_ISSUE_VALUE_LENGTH,
    MAX_WORD_LENGTH,
};
use crate::data_security::ai::strict_answer::to_one_line;
use crate::data_security::checks::check_of;
use crate::data_security::kinds::name_in_cloud;
use crate::data_security::posture::exposure;
use ou_ai::prompt_text::field;
use ou_ai::tool_serialize::{iso, parse_js_date, Row};
use ou_database_agent::js::utf16_prefix;
use ou_db_pg::PgRow;
use serde_json::{json, Value};

/// A group of issues that one mistake made, as whoever asks may read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Group {
    /// What the issues share.
    pub(super) cause: String,
    /// How many there are, how many are open and how many are fixed.
    pub(super) issues: u64,
    pub(super) open: u64,
    pub(super) fixed: u64,
}

/// A row as it is written.
#[derive(Default)]
struct Written {
    row: Row,
    marks: Marks,
}

impl Written {
    /// A word, a number or a moment of OneUptime's.
    fn own(mut self, key: &'static str, value: impl Into<Value>) -> Self {
        self.row.push((key, value.into()));
        self
    }

    /// A number of OneUptime's column `column`.
    fn number(self, key: &'static str, row: &PgRow, column: &str) -> Self {
        let number = row.get(column).cloned().unwrap_or(Value::Null);
        self.own(key, number)
    }

    /// The moment the column `column` holds, as JavaScript writes one.
    fn moment(self, key: &'static str, row: &PgRow, column: &str) -> Self {
        let moment = parse_js_date(text(row, column)).map(iso);
        self.own(key, json!(moment))
    }

    /// A text the customer's clouds, code or telemetry wrote (Node's `customerTextForRow`). What
    /// is secret in it is taken out, and counted, with the whole row's.
    fn theirs(mut self, key: &'static str, value: &str, most: usize) -> Self {
        let line = self.line(key, value, most);
        self.own(key, line)
    }

    fn line(&mut self, path: &str, value: &str, most: usize) -> String {
        // Never read more than a few times what can go in.
        let line = to_one_line(utf16_prefix(value, most.saturating_mul(4)));
        if line.is_empty() {
            return line;
        }
        self.marks.record(path, &line);
        field(Some(&line), most, None)
    }

    /// The names of the data types `ids`.
    fn data_types(mut self, ids: &[String], names: &DataTypeNamer) -> Self {
        let mut named = Vec::new();
        for (at, name) in names.names_of(ids).iter().enumerate() {
            let name = self.line(&format!("dataTypes[{at}]"), name, MAX_ISSUE_VALUE_LENGTH);
            if !name.is_empty() {
                named.push(name);
            }
        }
        self.own("dataTypes", named.join(", "))
    }

    fn group(self, group: Option<&Group>) -> Self {
        let Some(group) = group else {
            return self;
        };
        self.theirs("issueGroup", &group.cause, MAX_ISSUE_VALUE_LENGTH)
            .own("issueGroupIssues", group.issues)
            .own("issueGroupOpen", group.open)
            .own("issueGroupFixed", group.fixed)
    }

    fn done(self) -> Row {
        let Self { mut row, marks } = self;
        if !marks.paths().is_empty() {
            row.push(("textThatReadsLikeInstructions", json!(marks.paths())));
        }
        row
    }
}

/// How sensitive a store is: as a person set it, else as its scans found.
pub(super) fn sensitivity_of(store: &PgRow) -> String {
    let level = |column: &str| Some(text(store, column));
    effective_sensitivity_of(level("sensitivity"), level("sensitivityOverride"))
}

/// A store in a list (`storeRow`).
pub(super) fn store_row(store: &PgRow, names: &DataTypeNamer) -> Row {
    let exposed = match text(store, "exposure") {
        "" => exposure::UNKNOWN,
        exposed => exposed,
    };
    Written::default()
        .own("dataStoreId", text(store, "_id"))
        .theirs("name", text(store, "name"), MAX_ISSUE_VALUE_LENGTH)
        .own("kind", text(store, "kind"))
        .own("provider", text(store, "provider"))
        .theirs("region", text(store, "region"), MAX_ISSUE_VALUE_LENGTH)
        .own("environment", text(store, "environment"))
        .own("sensitivity", sensitivity_of(store))
        .data_types(&listed(store, "dataTypeIds"), names)
        .own("exposure", exposed)
        .own("publicByDesign", is_set(store, "isPublicByDesign"))
        .number("openIssues", store, "openIssueCount")
        .own("highestIssueSeverity", text(store, "highestIssueSeverity"))
        .number("riskScore", store, "riskScore")
        .moment("contentScannedAt", store, "contentScannedAt")
        .moment("configurationReadAt", store, "configurationReadAt")
        .done()
}

/// What was found at one place of a store (`findingRow`).
pub(super) fn finding_row(finding: &PgRow, names: &DataTypeNamer) -> Row {
    // The name the finding kept stands in only when nothing else knows it.
    let data_type = names.name_of(
        text(finding, "dataTypeId"),
        Some(text(finding, "dataTypeName")),
    );
    let mut row = Written::default()
        .theirs("dataType", &data_type, MAX_ISSUE_VALUE_LENGTH)
        .theirs(
            "location",
            text(finding, "location"),
            MAX_FINDING_LOCATION_LENGTH,
        )
        .theirs(
            "locationKind",
            text(finding, "locationKind"),
            MAX_WORD_LENGTH,
        )
        .own("confidence", text(finding, "confidence"))
        .number("matches", finding, "matchCount")
        .number("ofValuesSampled", finding, "valueCount")
        .number("distinctValues", finding, "distinctValues")
        .own("scrubbedAtIngest", is_set(finding, "isScrubbed"));
    if is_set(finding, "isAiSuggested") {
        row = row.own("suggestedByOneUptimeAi", true);
    }
    if is_set(finding, "isConfirmed") {
        row = row.own("confirmedByAPerson", true);
    }
    row.moment("lastSeenAt", finding, "lastSeenAt").done()
}

fn access_fields(entry: &PgRow) -> Written {
    let principal = match text(entry, "principalName") {
        "" => text(entry, "principal"),
        name => name,
    };
    Written::default()
        .theirs("principal", principal, MAX_ISSUE_VALUE_LENGTH)
        .theirs(
            "principalId",
            text(entry, "principal"),
            MAX_ISSUE_VALUE_LENGTH,
        )
        .own("type", text(entry, "principalType"))
        .own("level", text(entry, "accessLevel"))
        .theirs(
            "grantedVia",
            text(entry, "grantedVia"),
            MAX_ISSUE_VALUE_LENGTH,
        )
        .own("public", is_set(entry, "isPublic"))
        .own("outsideYourAccounts", is_set(entry, "isExternal"))
        .own("seenInTraces", is_set(entry, "isSeenInTraces"))
        .moment("lastUsedAt", entry, "lastUsedAt")
}

/// Who can reach a store, and how (`accessRow`).
pub(super) fn access_row(entry: &PgRow) -> Row {
    access_fields(entry).done()
}

/// What a principal can reach: the way in, then the store (`reachableStoreRow`).
pub(super) fn reachable_store_row(entry: &PgRow, store: &PgRow, names: &DataTypeNamer) -> Row {
    access_fields(entry)
        .theirs("store", text(store, "name"), MAX_ISSUE_VALUE_LENGTH)
        .own("dataStoreId", text(store, "_id"))
        .own("storeKind", text(store, "kind"))
        .own("sensitivity", sensitivity_of(store))
        .data_types(&listed(store, "dataTypeIds"), names)
        .number("riskScore", store, "riskScore")
        .done()
}

/// An issue in a list (`issueListRow`).
pub(super) fn issue_list_row(issue: &PgRow, group: Option<&Group>) -> Row {
    Written::default()
        .own("dataSecurityIssueId", text(issue, "_id"))
        .theirs("title", text(issue, "title"), MAX_ISSUE_VALUE_LENGTH)
        .theirs(
            "store",
            related(issue, "dataStore", "name"),
            MAX_ISSUE_VALUE_LENGTH,
        )
        .own("storeKind", related(issue, "dataStore", "kind"))
        .own("dataStoreId", text(issue, "dataStoreId"))
        .own("checkId", text(issue, "checkId"))
        .own("severity", text(issue, "severity"))
        .number("riskScore", issue, "riskScore")
        .own("status", text(issue, "status"))
        .moment("firstDetectedAt", issue, "firstDetectedAt")
        .group(group)
        .done()
}

/// An open issue under its store (`storeIssueRow`).
pub(super) fn store_issue_row(issue: &PgRow) -> Row {
    Written::default()
        .own("dataSecurityIssueId", text(issue, "_id"))
        .theirs("title", text(issue, "title"), MAX_ISSUE_VALUE_LENGTH)
        .own("checkId", text(issue, "checkId"))
        .own("severity", text(issue, "severity"))
        .number("riskScore", issue, "riskScore")
        .done()
}

/// One issue: what its check saw, why that matters and how it is fixed on the store's cloud
/// (`issueRow`).
pub(super) fn issue_row(issue: &PgRow, names: &DataTypeNamer, group: Option<&Group>) -> Row {
    let of_store = |column: &str| related(issue, "dataStore", column);
    let check_id = text(issue, "checkId");
    let check = check_of(check_id);
    let either = |stored: &'static str, known: Option<&'static str>| match text(issue, stored) {
        "" => known.unwrap_or_default().to_string(),
        stored => stored.to_string(),
    };
    // Only a sensitivity that was read: one whoever asks may not read is not "Public".
    let sensitivity = match of_store("sensitivity") {
        "" => String::new(),
        level => effective_sensitivity_of(Some(level), Some(of_store("sensitivityOverride"))),
    };
    let why_it_matters = check
        .and_then(|_| CHECK_TEXTS.iter().find(|texts| texts.id == check_id))
        .map(|texts| texts.why_it_matters);
    let row = Written::default()
        .own("dataSecurityIssueId", text(issue, "_id"))
        .theirs(
            "title",
            &either("title", check.map(|check| check.title)),
            MAX_ISSUE_VALUE_LENGTH,
        )
        .own("checkId", check_id)
        .own(
            "group",
            either("checkGroup", check.map(|check| check.group)),
        )
        .own("severity", text(issue, "severity"))
        .number("riskScore", issue, "riskScore")
        .own("status", text(issue, "status"))
        .theirs("store", of_store("name"), MAX_ISSUE_VALUE_LENGTH)
        .own("storeKind", of_store("kind"))
        .theirs("region", of_store("region"), MAX_ISSUE_VALUE_LENGTH)
        .own("dataStoreId", text(issue, "dataStoreId"))
        .own("storeSensitivity", sensitivity)
        .own("exposure", of_store("exposure"))
        .data_types(&listed(issue, "dataTypeIds"), names)
        .theirs(
            "evidence",
            text(issue, "evidence"),
            MAX_ISSUE_EVIDENCE_LENGTH,
        )
        .own(
            "whatIsWrong",
            check_description(check_id).unwrap_or_default(),
        )
        .own("whyItMatters", why_it_matters.unwrap_or_default());
    with_fix(
        row,
        check_id,
        of_store("kind"),
        of_store("providerResourceId"),
    )
    .moment("firstDetectedAt", issue, "firstDetectedAt")
    .moment("lastDetectedAt", issue, "lastDetectedAt")
    .moment("resolvedAt", issue, "resolvedAt")
    .moment("acceptedUntil", issue, "acceptedUntil")
    .own("securityCaseId", text(issue, "securityCaseId"))
    .own("alertId", text(issue, "alertId"))
    .own("incidentId", text(issue, "incidentId"))
    .group(group)
    .done()
}

/// `row` with how what the check `check_id` found is fixed on a store of `kind`: the steps in the
/// cloud's console, the command and the Terraform, each for the store of the row, by its name in
/// its cloud, which its id there `cloud_id` says, else by the one it is shown under.
fn with_fix(mut row: Written, check_id: &str, kind: &str, cloud_id: &str) -> Written {
    let key = match kind {
        "" => None,
        kind => check_of(check_id).and_then(|_| remediation_key(check_id, kind)),
    };
    let Some(key) = key else {
        return row;
    };
    let in_cloud = row.line(
        "store",
        name_in_cloud(kind, cloud_id).unwrap_or_default(),
        MAX_ISSUE_VALUE_LENGTH,
    );
    let written = |key: &str| {
        row.row
            .iter()
            .find(|(name, _)| *name == key)
            .and_then(|(_, value)| value.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let name = [in_cloud, written("store")]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| "<store>".to_string());
    let region = written("region");
    let fill = |text: &str| fill_remediation_text(text, &name, &region);
    let steps: Vec<String> = CHECK_TEXTS
        .iter()
        .filter(|texts| texts.id == check_id)
        .flat_map(|texts| texts.remediation)
        .filter(|(of, _)| *of == key)
        .flat_map(|(_, steps)| *steps)
        .enumerate()
        .map(|(at, step)| format!("{}. {}", at + 1, fill(step)))
        .collect();
    let commands = check_commands(check_id, key);
    let command = |command: Option<&str>| command.map(fill).unwrap_or_default();
    let cli = command(commands.and_then(|commands| commands.cli));
    let terraform = command(commands.and_then(|commands| commands.terraform));
    row.own("fixSteps", steps.join(" "))
        .own("fixCli", cli)
        .own("fixTerraform", terraform)
}
