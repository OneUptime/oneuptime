//! What a production review of a pull request reports (Node's `Types/CodeRepository/
//! ProductionReview`): the report's parts, as the review's page and its comment read them. The
//! keys are Node's, so a report stored by Node reads the same.

use serde::{Deserialize, Serialize};

/// How close to the change a finding is (`ProductionReviewWhere`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProductionReviewWhere {
    /// At a line this pull request changes or deletes.
    ChangedLine,
    /// Inside a function this pull request changes.
    ChangedFunction,
    /// In a file this pull request changes.
    ChangedFile,
}

impl ProductionReviewWhere {
    /// The closer first (`WHERE_RANK`).
    pub fn rank(self) -> u8 {
        match self {
            Self::ChangedLine => 0,
            Self::ChangedFunction => 1,
            Self::ChangedFile => 2,
        }
    }
}

/// How an operation (a span name) was found to run the changed code
/// (`ProductionReviewOperationMatch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProductionReviewOperationMatch {
    /// Its spans' `code.*` attributes name the changed file.
    CodeAttribute,
    /// The change edits the route it serves (`/api/orders/:id`).
    Route,
    /// It is named after a function the change edits.
    FunctionName,
}

impl ProductionReviewOperationMatch {
    /// The surer first (`MATCH_RANK`).
    pub fn rank(self) -> u8 {
        match self {
            Self::CodeAttribute => 0,
            Self::Route => 1,
            Self::FunctionName => 2,
        }
    }
}

/// A service the change's code runs in (`ProductionReviewServiceJSON`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewServiceJson {
    pub id: String,
    pub name: String,
    /// Spans in the traces window, when the service sends traces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p99_ms: Option<f64>,
}

/// The commit an exception's file or line was last changed in
/// (`ProductionReviewExceptionSuspectCommitJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewExceptionSuspectCommitJson {
    pub sha: String,
    pub short_sha: String,
    pub author: String,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request_number: Option<u64>,
    pub precision: String,
}

/// A recent commit attributed to exceptions or hot functions in the changed code
/// (`ProductionReviewSuspectCommitJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewSuspectCommitJson {
    pub sha: String,
    pub short_sha: String,
    pub subject: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub committed_at: Option<String>,
    pub pull_request_numbers: Vec<u64>,
    pub best_precision: String,
    pub matched_files: Vec<String>,
    pub reasons: Vec<String>,
}

/// An exception group thrown in the changed code (`ProductionReviewExceptionJSON`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewExceptionJson {
    pub exception_id: String,
    /// Its type (`TypeError`): the name of code, on one line.
    #[serde(rename = "type")]
    pub exception_type: String,
    pub service_id: String,
    pub service_name: String,
    /// The changed file, as the repository names it.
    pub path: String,
    /// The line the stack frame names, as the deployed code numbers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// The changed function the frame runs in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_name: Option<String>,
    #[serde(rename = "where")]
    pub where_: ProductionReviewWhere,
    /// In the exceptions window, or in all (`is_window_count` false).
    pub occurrences: u64,
    pub is_window_count: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seen_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    pub is_unhandled: bool,
    /// First seen inside the exceptions window.
    pub is_new: bool,
    /// The most recent commit attributed to its file or line, when one was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspect_commit: Option<ProductionReviewExceptionSuspectCommitJson>,
}

/// An operation (span name) that runs the changed code (`ProductionReviewOperationJSON`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewOperationJson {
    pub name: String,
    pub service_id: String,
    pub service_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_name: Option<String>,
    pub matched_by: ProductionReviewOperationMatch,
    /// Spans in the traces window.
    pub request_count: u64,
    pub error_count: u64,
    pub p95_ms: f64,
}

/// A function of the changed code that takes a share of a profile
/// (`ProductionReviewHotFunctionJSON`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewHotFunctionJson {
    pub function_name: String,
    pub path: String,
    pub service_id: String,
    pub service_name: String,
    /// Of the whole profile window, in percent: with what it calls, and alone.
    pub total_percent: f64,
    pub self_percent: f64,
    pub is_changed_function: bool,
    /// What the profile measures ("CPU time").
    pub profile_kind: String,
}

/// An incident of a service the change runs in (`ProductionReviewIncidentJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewIncidentJson {
    pub incident_id: String,
    /// "INC-45", "#45": never its title.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    pub is_open: bool,
    pub declared_at: String,
    /// The changed file or function its root cause, remediation or postmortem names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentions: Option<String>,
}

/// The incidents of the services the change runs in (`ProductionReviewIncidentsJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewIncidentsJson {
    /// Incidents declared in the window on the services the change runs in.
    pub total: u64,
    pub open: u64,
    pub items: Vec<ProductionReviewIncidentJson>,
}

/// A recent deploy of a service the change runs in that OneUptime suspects
/// (`ProductionReviewDeployJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewDeployJson {
    pub service_id: String,
    pub service_name: String,
    pub at: String,
    /// Its version or commit, as the deploy was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// What got worse after it, in OneUptime's words.
    pub impact: String,
}

/// A part of a review's report, as a part that could not be read names it
/// (`ProductionReviewSection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProductionReviewSection {
    Services,
    Exceptions,
    Operations,
    Profiles,
    Incidents,
    Deploys,
    /// The watched tables a migration or a dbt model changes (Data Observability).
    Data,
    /// What the change writes of sensitive data to telemetry, does to a store of it, or adds a
    /// column for (#10376): read from the diff itself.
    SensitiveData,
}

impl ProductionReviewSection {
    /// Its name, as Node's enum spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Services => "Services",
            Self::Exceptions => "Exceptions",
            Self::Operations => "Operations",
            Self::Profiles => "Profiles",
            Self::Incidents => "Incidents",
            Self::Deploys => "Deploys",
            Self::Data => "Data",
            Self::SensitiveData => "SensitiveData",
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_finding_is_written_with_nodes_keys() {
        let exception = ProductionReviewExceptionJson {
            exception_id: "e-1".to_string(),
            exception_type: "TypeError".to_string(),
            service_id: "s-1".to_string(),
            service_name: "checkout".to_string(),
            path: "src/a.ts".to_string(),
            line: Some(12),
            function_name: None,
            where_: ProductionReviewWhere::ChangedLine,
            occurrences: 40,
            is_window_count: true,
            first_seen_at: None,
            last_seen_at: None,
            is_unhandled: false,
            is_new: true,
            suspect_commit: None,
        };
        assert_eq!(
            serde_json::to_value(&exception).ok(),
            Some(json!({
                "exceptionId": "e-1",
                "type": "TypeError",
                "serviceId": "s-1",
                "serviceName": "checkout",
                "path": "src/a.ts",
                "line": 12,
                "where": "ChangedLine",
                "occurrences": 40,
                "isWindowCount": true,
                "isUnhandled": false,
                "isNew": true
            }))
        );
        let operation: Result<ProductionReviewOperationJson, _> = serde_json::from_value(json!({
            "name": "GET /a",
            "serviceId": "s-1",
            "serviceName": "checkout",
            "matchedBy": "Route",
            "requestCount": 3,
            "errorCount": 0,
            "p95Ms": 1.5
        }));
        assert_eq!(
            operation.ok().map(|operation| operation.matched_by),
            Some(ProductionReviewOperationMatch::Route)
        );
    }

    #[test]
    fn a_section_is_written_as_nodes_enum_writes_it() {
        for section in [
            ProductionReviewSection::Services,
            ProductionReviewSection::Exceptions,
            ProductionReviewSection::Operations,
            ProductionReviewSection::Profiles,
            ProductionReviewSection::Incidents,
            ProductionReviewSection::Deploys,
            ProductionReviewSection::Data,
            ProductionReviewSection::SensitiveData,
        ] {
            assert_eq!(
                serde_json::to_value(section).ok(),
                Some(serde_json::json!(section.as_str()))
            );
        }
    }
}
