//! Where a security event keeps the field a rule names (`resolveSigmaField`): the columns by
//! their own names and by the names other products give them, whatever the case, and any other
//! name an attribute's key as written.

/// Where a field is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SigmaField {
    /// A column of text.
    Text(&'static str),
    /// A column of numbers.
    Number(&'static str),
    /// A column holding a list of texts.
    Array(&'static str),
    /// An attribute, by its key.
    Attribute(String),
}

const TEXT_COLUMNS: [&str; 29] = [
    "eventUid",
    "categoryName",
    "className",
    "activityName",
    "severityName",
    "statusName",
    "message",
    "vendorName",
    "productName",
    "ruleId",
    "ruleName",
    "principalUser",
    "principalHost",
    "principalIp",
    "principalProcess",
    "processName",
    "processPath",
    "processCommandLine",
    "parentProcessName",
    "parentProcessPath",
    "parentProcessCommandLine",
    "targetUser",
    "targetHost",
    "targetIp",
    "targetResource",
    "traceId",
    "spanId",
    "sessionId",
    "requestOutcome",
];
const NUMBER_COLUMNS: [&str; 4] = ["categoryUid", "classUid", "severityId", "targetPort"];
const ARRAY_COLUMNS: [&str; 3] = ["mitreTactics", "mitreTechniques", "observables"];

/// The names other products give a column, in lower case (`FIELD_ALIASES`).
const ALIASES: [(&str, &str); 43] = [
    ("user", "principalUser"),
    ("username", "principalUser"),
    ("user.name", "principalUser"),
    ("targetuser", "targetUser"),
    ("target_user", "targetUser"),
    ("host", "principalHost"),
    ("hostname", "principalHost"),
    ("computer", "principalHost"),
    ("computername", "principalHost"),
    ("host.name", "principalHost"),
    ("targethost", "targetHost"),
    ("target_host", "targetHost"),
    ("src_ip", "principalIp"),
    ("source_ip", "principalIp"),
    ("sourceip", "principalIp"),
    ("sourceaddress", "principalIp"),
    ("source.ip", "principalIp"),
    ("dst_ip", "targetIp"),
    ("destination_ip", "targetIp"),
    ("destinationip", "targetIp"),
    ("destinationaddress", "targetIp"),
    ("destination.ip", "targetIp"),
    ("target_ip", "targetIp"),
    ("dst_port", "targetPort"),
    ("destination_port", "targetPort"),
    ("destinationport", "targetPort"),
    ("target_port", "targetPort"),
    ("commandline", "processCommandLine"),
    ("command_line", "processCommandLine"),
    ("cmdline", "processCommandLine"),
    ("processcommandline", "processCommandLine"),
    ("process.command_line", "processCommandLine"),
    ("image", "processPath"),
    ("process.executable", "processPath"),
    ("parentimage", "parentProcessPath"),
    ("process.parent.executable", "parentProcessPath"),
    ("parentcommandline", "parentProcessCommandLine"),
    ("process.parent.command_line", "parentProcessCommandLine"),
    ("msg", "message"),
    ("trace_id", "traceId"),
    ("span_id", "spanId"),
    ("session_id", "sessionId"),
    ("request_outcome", "requestOutcome"),
];

/// Where the field a rule names is kept.
pub fn resolve_field(field: &str) -> SigmaField {
    let lowered = field.to_lowercase();
    let column = ALIASES
        .iter()
        .find(|(alias, _)| *alias == lowered)
        .map_or(lowered.as_str(), |(_, column)| column);
    let named = |columns: &'static [&'static str]| {
        columns
            .iter()
            .find(|name| name.eq_ignore_ascii_case(column))
            .copied()
    };
    if let Some(column) = named(&NUMBER_COLUMNS) {
        SigmaField::Number(column)
    } else if let Some(column) = named(&ARRAY_COLUMNS) {
        SigmaField::Array(column)
    } else if let Some(column) = named(&TEXT_COLUMNS) {
        SigmaField::Text(column)
    } else {
        SigmaField::Attribute(field.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_is_found_by_its_column_its_other_names_or_as_an_attribute() {
        for (field, column) in [
            ("User", SigmaField::Text("principalUser")),
            ("CommandLine", SigmaField::Text("processCommandLine")),
            ("PARENTPROCESSNAME", SigmaField::Text("parentProcessName")),
            ("dst_port", SigmaField::Number("targetPort")),
            ("classuid", SigmaField::Number("classUid")),
            ("Observables", SigmaField::Array("observables")),
            ("EventID", SigmaField::Attribute("EventID".to_owned())),
            ("action", SigmaField::Attribute("action".to_owned())),
            ("", SigmaField::Attribute(String::new())),
        ] {
            assert_eq!(resolve_field(field), column, "{field}");
        }
    }

    /// Node's lists, as `SigmaClickhouseCompiler.ts` holds them: 43 other names and 36 columns.
    /// No other name reaches a column - those below read each event's attribute, as on Node.
    #[test]
    fn only_nodes_names_reach_a_column() {
        assert_eq!(ALIASES.len(), 43);
        assert_eq!(
            TEXT_COLUMNS.len() + NUMBER_COLUMNS.len() + ARRAY_COLUMNS.len(),
            36
        );
        for (alias, column) in ALIASES {
            assert_ne!(
                resolve_field(alias),
                SigmaField::Attribute(alias.to_owned()),
                "{alias} names {column}"
            );
        }
        for field in [
            "status",
            "outcome",
            "severity",
            "level",
            "category",
            "event_type",
            "action",
            "activity",
            "description",
            "vendor",
            "product",
            "resource",
            "url",
            "uri",
            "actor",
            "client_ip",
            "event_uid",
        ] {
            assert_eq!(
                resolve_field(field),
                SigmaField::Attribute(field.to_owned()),
                "{field}"
            );
        }
    }
}
