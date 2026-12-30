//! What a column's type and marks mean to those who describe the column: the API's description and
//! the tools of the MCP server.

use crate::{ChColumnDescriptor, PgColumnDescriptor};

/// Query operator groups allowed per column logical type.
///
/// Column types are Common's `TableColumnType` values, as ou-schema-ir holds them (`"Object ID"`,
/// `"Long Text"`, ...), not the enum's keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryOperatorFamily {
    /// `IsNull`, `NotNull` (`Monitor Steps`, `File`, `Buffer`).
    Presence,
    /// `Presence` + `EqualTo`, `NotEqual`, `EqualToOrNull`.
    Common,
    /// `Common` + `Includes` (`Object ID`, `Email`, `Phone`, `Hashed String`, `Slug`).
    Id,
    /// `Id` + `Search` (`Text`, `Long Text`, `Very Long Text`, `Name`, `Description`, `Domain`,
    /// `Markdown`).
    Text,
    /// `Common` + `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`
    /// (the numbers and `Date`).
    Range,
    /// `Text` + `Range` (`JSON`).
    Json,
    /// `Presence` + `Includes`, all that a list of related records can be asked (`Entity Array`).
    EntityArray,
}

impl QueryOperatorFamily {
    /// Classifies a `TableColumnType` value into its exact query operator family (a column
    /// without one is text).
    pub fn for_column_type(column_type: Option<&str>) -> Self {
        match column_type.unwrap_or("Text") {
            "Monitor Steps" | "File" | "Buffer" => Self::Presence,
            "Object ID" | "Email" | "Phone" | "Hashed String" | "Slug" => Self::Id,
            "Text" | "Long Text" | "Very Long Text" | "Name" | "Description" | "Domain"
            | "Markdown" => Self::Text,
            "Number"
            | "Positive Number"
            | "Big Positive Number"
            | "Big Number"
            | "Small Positive Number"
            | "Small Number"
            | "Date" => Self::Range,
            "JSON" => Self::Json,
            "Entity Array" => Self::EntityArray,
            _ => Self::Common,
        }
    }

    /// Returns the exact sorted list of supported query operators for this family.
    pub fn operators(self) -> &'static [&'static str] {
        match self {
            Self::Presence => &["IsNull", "NotNull"],
            Self::Common => &["EqualTo", "EqualToOrNull", "IsNull", "NotEqual", "NotNull"],
            Self::Id => &[
                "EqualTo",
                "EqualToOrNull",
                "Includes",
                "IsNull",
                "NotEqual",
                "NotNull",
            ],
            Self::Text => &[
                "EqualTo",
                "EqualToOrNull",
                "Includes",
                "IsNull",
                "NotEqual",
                "NotNull",
                "Search",
            ],
            Self::Range => &[
                "EqualTo",
                "EqualToOrNull",
                "GreaterThan",
                "GreaterThanOrEqual",
                "InBetween",
                "IsNull",
                "LessThan",
                "LessThanOrEqual",
                "NotEqual",
                "NotNull",
            ],
            Self::Json => &[
                "EqualTo",
                "EqualToOrNull",
                "GreaterThan",
                "GreaterThanOrEqual",
                "InBetween",
                "Includes",
                "IsNull",
                "LessThan",
                "LessThanOrEqual",
                "NotEqual",
                "NotNull",
                "Search",
            ],
            Self::EntityArray => &["Includes", "IsNull", "NotNull"],
        }
    }
}

/// Built-in enum values for `TableColumnType::CustomFieldType` (`ModelSchema.ts`).
const CUSTOM_FIELD_TYPE_VALUES: &[&str] = &[
    "Text",
    "Number",
    "Boolean",
    "Dropdown",
    "MultiSelectDropdown",
    "Date",
    "DateTime",
    "LongText",
    "Markdown",
    "File",
    "MultipleFiles",
];

/// Every type a monitor can have (`MonitorType`), in the order the pages list them.
pub const MONITOR_TYPES: &[&str] = &[
    "Manual",
    "Website",
    "API",
    "Ping",
    "Kubernetes",
    "Docker",
    "Host",
    "Podman",
    "Docker Swarm",
    "Proxmox",
    "OpenStack",
    "VMware",
    "XCP-ng",
    "Ceph",
    "Storage Array",
    "IoT Device",
    "IP",
    "Incoming Request",
    "Incoming Email",
    "Port",
    "Server",
    "SSL Certificate",
    "SQL Query",
    "Database",
    "Synthetic Monitor",
    "Custom JavaScript Code",
    "Logs",
    "Metrics",
    "Traces",
    "Exceptions",
    "Profiles",
    "Security Events",
    "AI / LLM",
    "Network Device",
    "DNS",
    "DNSSEC",
    "NTP",
    "Domain",
    "External Status Page",
    "Probe Status",
];

/// Built-in enum values for `TableColumnType::WorkflowStatus` (`ModelSchema.ts`).
const WORKFLOW_STATUS_VALUES: &[&str] = &[
    "Scheduled",
    "Running",
    "Waiting",
    "Success",
    "Error",
    "Timeout",
    "Workflow Count Exceeded",
    "Not Scheduled",
];

impl PgColumnDescriptor {
    /// The only values the column takes, where it takes some and no others: those the model
    /// names, or those of its type.
    pub fn values_it_takes(&self) -> &'static [&'static str] {
        let declared = self.allowed_values();
        if !declared.is_empty() {
            return declared;
        }
        match self.column_type {
            Some("Custom Field Type") => CUSTOM_FIELD_TYPE_VALUES,
            Some("Monitor Type") => MONITOR_TYPES,
            Some("Workflow Status") => WORKFLOW_STATUS_VALUES,
            _ => &[],
        }
    }

    /// Whether nobody but OneUptime ever writes the column.
    pub fn is_written_only_by_oneuptime(&self) -> bool {
        self.computed || self.server_owned == Some("always")
    }

    fn is_encrypted_text(&self) -> bool {
        self.encrypted
            && matches!(
                self.column_type,
                Some("Text" | "Long Text" | "Very Long Text")
            )
    }

    /// Whether the column keeps only the hash of a secret, which nobody can be shown again.
    pub fn is_kept_as_a_hash(&self) -> bool {
        self.hashed || matches!(self.column_type, Some("Hashed String" | "Password"))
    }

    /// Whether the column holds a secret, or the hash of one (`ModelSchema.isSecretColumn`).
    pub fn holds_a_secret(&self) -> bool {
        self.secret || self.is_kept_as_a_hash() || self.is_encrypted_text()
    }

    /// Whether the column's model keeps it secret, whatever its name and its type are: as a hash,
    /// encrypted, shown once, or marked as a secret because it is stored as it is. The CLI and
    /// the tools of the MCP server answer such a column only to whoever names it.
    ///
    /// [`Self::holds_a_secret`] is what the API's description marks, and leaves out a map of
    /// secrets that is encrypted as a whole.
    pub fn is_kept_secret(&self) -> bool {
        self.encrypted || self.shown_once || self.holds_a_secret()
    }

    /// Whether a form or a client shows the column's value as it shows a password.
    pub fn is_shown_like_a_password(&self) -> bool {
        !self.shown_once
            && (matches!(self.column_type, Some("Hashed String" | "Password"))
                || self.is_encrypted_text())
    }

    /// Whether a sort may name the column: it holds one plain value that orders as people read
    /// it, and no secret.
    pub fn is_sortable(&self) -> bool {
        !self.holds_a_secret()
            && matches!(
                self.column_type,
                Some(
                    "Very Long Text"
                        | "Slug"
                        | "Text"
                        | "Long Text"
                        | "Name"
                        | "Domain"
                        | "Number"
                        | "Small Number"
                        | "Small Positive Number"
                        | "Positive Number"
                        | "Big Number"
                        | "Big Positive Number"
                        | "Date"
                        | "Boolean"
                        | "Description"
                        | "Object ID"
                )
            )
    }
}

impl ChColumnDescriptor {
    /// Whether a sort may name the column: it holds one value, not a list or a map.
    pub fn is_sortable(&self) -> bool {
        !self.column_type.starts_with("Array")
            && !matches!(
                self.column_type,
                "JSON" | "JSON Array" | "Map(String, String)"
            )
    }
}

#[cfg(test)]
mod tests {
    use super::MONITOR_TYPES;

    #[test]
    fn every_monitor_type_is_known() {
        let node = include_str!("../../../../packages/Common/Types/Monitor/MonitorType.ts");
        let body = node.split("enum MonitorType {").nth(1).unwrap_or_default();
        let body = body.split("\n}").next().unwrap_or_default();
        let types: Vec<&str> = body
            .lines()
            .filter_map(|line| line.trim().strip_suffix("\","))
            .filter_map(|line| line.split_once(" = \""))
            .map(|(_, value)| value)
            .collect();
        assert_eq!(types, MONITOR_TYPES);
    }
}
