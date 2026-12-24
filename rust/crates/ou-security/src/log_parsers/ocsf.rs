//! OCSF severities, event classes and categories (`OcsfSeverity.ts`, `OcsfEventClass.ts`).

/// OCSF severity levels, by the names a row stores. One nothing says is `Unknown`, as OCSF's 0 is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OcsfSeverity {
    /// 0.
    #[default]
    Unknown,
    /// 1.
    Informational,
    /// 2.
    Low,
    /// 3.
    Medium,
    /// 4.
    High,
    /// 5.
    Critical,
    /// 6.
    Fatal,
    /// 99.
    Other,
}

impl OcsfSeverity {
    /// The name a row stores.
    pub fn as_str(self) -> &'static str {
        match self {
            OcsfSeverity::Unknown => "Unknown",
            OcsfSeverity::Informational => "Informational",
            OcsfSeverity::Low => "Low",
            OcsfSeverity::Medium => "Medium",
            OcsfSeverity::High => "High",
            OcsfSeverity::Critical => "Critical",
            OcsfSeverity::Fatal => "Fatal",
            OcsfSeverity::Other => "Other",
        }
    }

    /// The id a row stores beside the name (`OcsfSeverityId`).
    pub fn id(self) -> i32 {
        match self {
            OcsfSeverity::Unknown => 0,
            OcsfSeverity::Informational => 1,
            OcsfSeverity::Low => 2,
            OcsfSeverity::Medium => 3,
            OcsfSeverity::High => 4,
            OcsfSeverity::Critical => 5,
            OcsfSeverity::Fatal => 6,
            OcsfSeverity::Other => 99,
        }
    }

    /// The severity of an OCSF `severity_id`; Unknown for a number that is none of OCSF's.
    pub fn from_id(id: f64) -> OcsfSeverity {
        [
            OcsfSeverity::Informational,
            OcsfSeverity::Low,
            OcsfSeverity::Medium,
            OcsfSeverity::High,
            OcsfSeverity::Critical,
            OcsfSeverity::Fatal,
            OcsfSeverity::Other,
        ]
        .into_iter()
        .find(|severity| f64::from(severity.id()) == id)
        .unwrap_or_default()
    }

    /// `normalizeOcsfSeverity`: loose severity text (UDM, syslog levels, vendors' words), `None`
    /// for anything it does not know.
    pub fn from_text(text: &str) -> Option<OcsfSeverity> {
        let normalized = super::js::js_trim(text).to_uppercase();

        Some(match normalized.as_str() {
            "UNKNOWN" | "UNKNOWN_SEVERITY" => OcsfSeverity::Unknown,
            "NONE" | "INFO" | "INFORMATION" | "INFORMATIONAL" | "NOTICE" | "DEBUG" => {
                OcsfSeverity::Informational
            }
            "LOW" | "WARN" | "WARNING" => OcsfSeverity::Low,
            "MEDIUM" | "MODERATE" | "ERR" | "ERROR" => OcsfSeverity::Medium,
            "HIGH" | "SEVERE" => OcsfSeverity::High,
            "CRITICAL" | "CRIT" | "ALERT" => OcsfSeverity::Critical,
            "FATAL" | "EMERGENCY" => OcsfSeverity::Fatal,
            _ => return None,
        })
    }
}

/// The OCSF categories, by id and name.
const CATEGORIES: [(i32, &str); 7] = [
    (0, "Uncategorized"),
    (1, "System Activity"),
    (2, "Findings"),
    (3, "Identity & Access Management"),
    (4, "Network Activity"),
    (5, "Discovery"),
    (6, "Application Activity"),
];

/// The OCSF classes OneUptime maps events onto: uid, name, category id.
const CLASSES: [(i32, &str, i32); 35] = [
    (0, "Base Event", 0),
    (1001, "File System Activity", 1),
    (1003, "Kernel Extension Activity", 1),
    (1005, "Module Activity", 1),
    (1006, "Scheduled Job Activity", 1),
    (1007, "Process Activity", 1),
    (1008, "Event Log Activity", 1),
    (1009, "Script Activity", 1),
    (2002, "Vulnerability Finding", 2),
    (2003, "Compliance Finding", 2),
    (2004, "Detection Finding", 2),
    (2005, "Incident Finding", 2),
    (3001, "Account Change", 3),
    (3002, "Authentication", 3),
    (3003, "Authorize Session", 3),
    (3004, "Entity Management", 3),
    (3005, "User Access Management", 3),
    (3006, "Group Management", 3),
    (4001, "Network Activity", 4),
    (4002, "HTTP Activity", 4),
    (4003, "DNS Activity", 4),
    (4004, "DHCP Activity", 4),
    (4005, "RDP Activity", 4),
    (4006, "SMB Activity", 4),
    (4007, "SSH Activity", 4),
    (4008, "FTP Activity", 4),
    (4009, "Email Activity", 4),
    (5001, "Device Inventory Info", 5),
    (5002, "Device Config State", 5),
    (6001, "Web Resources Activity", 6),
    (6002, "Application Lifecycle", 6),
    (6003, "API Activity", 6),
    (6006, "File Hosting Activity", 6),
    (201001, "Registry Key Activity", 1),
    (201002, "Registry Value Activity", 1),
];

/// `ocsfEventClassByUid(uid)?.name`.
pub fn ocsf_class_name(uid: i32) -> Option<&'static str> {
    CLASSES
        .iter()
        .find(|(class_uid, _, _)| *class_uid == uid)
        .map(|(_, name, _)| *name)
}

fn category_name(id: i32) -> &'static str {
    CATEGORIES
        .iter()
        .find(|(category_id, _)| *category_id == id)
        .map(|(_, name)| *name)
        .unwrap_or("Uncategorized")
}

/// `ocsfCategoryForClassUid`: the class's category, else the one its thousands name, else
/// Uncategorized.
pub fn ocsf_category_for_class_uid(uid: i32) -> (i32, &'static str) {
    if let Some((_, _, category)) = CLASSES.iter().find(|(class_uid, _, _)| *class_uid == uid) {
        return (*category, category_name(*category));
    }

    let derived = uid.div_euclid(1000);

    if derived != 0 && CATEGORIES.iter().any(|(id, _)| *id == derived) {
        return (derived, category_name(derived));
    }

    (0, "Uncategorized")
}
