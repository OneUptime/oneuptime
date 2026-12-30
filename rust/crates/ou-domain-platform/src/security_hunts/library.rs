//! The Hunt Library's starters, as the server knows them (Node's
//! `Types/SecurityEvent/SecurityHuntLibrary`): the id a hunt added from one keeps
//! (`libraryHuntId`), and its search, in the Events search bar's language. Their titles and
//! descriptions are the Dashboard's to show.

/// One starter (`SecurityHuntLibraryEntry`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecurityHuntLibraryEntry {
    /// Stable: kept on the hunt it becomes.
    pub id: &'static str,
    /// What it searches for, as written.
    pub search_query: &'static str,
}

const fn starter(id: &'static str, search_query: &'static str) -> SecurityHuntLibraryEntry {
    SecurityHuntLibraryEntry { id, search_query }
}

/// Every starter, in the library's order (`SECURITY_HUNT_LIBRARY`).
pub const SECURITY_HUNT_LIBRARY: [SecurityHuntLibraryEntry; 18] = [
    starter("failed-sign-ins", "class:Authentication status:Failure"),
    starter(
        "admin-sign-ins",
        "class:Authentication status:Success user:*admin*",
    ),
    starter(
        "accounts-created",
        r#"class:"Account Change" activity:Create"#,
    ),
    starter(
        "okta-admin-privileges-granted",
        "@eventType:(user.account.privilege.grant OR group.privilege.grant)",
    ),
    starter(
        "encoded-powershell",
        "processname:powershell.exe commandline:-enc",
    ),
    starter(
        "certutil-downloads",
        "processname:certutil.exe commandline:urlcache",
    ),
    starter(
        "shadow-copies-deleted",
        "processname:vssadmin.exe commandline:delete",
    ),
    starter(
        "scheduled-tasks-created",
        "processname:schtasks.exe commandline:/create",
    ),
    starter("commands-run-with-sudo", "product:sudo activity:Launch"),
    starter("windows-event-logs-cleared", "@EventID:(1102 OR 104)"),
    starter("aws-root-account-activity", "@userIdentity.type:Root"),
    starter(
        "aws-console-sign-ins-without-mfa",
        "@eventName:ConsoleLogin @additionalEventData.MFAUsed:No",
    ),
    starter("aws-access-keys-created", "@eventName:CreateAccessKey"),
    starter(
        "remote-desktop-connections",
        r#"class:"Network Activity" targetport:3389"#,
    ),
    starter("threat-intel-matches", "@threat.matched:true"),
    starter(
        "sql-injection-in-requests",
        r#"class:"HTTP Activity" resource:"union select""#,
    ),
    starter(
        "attacks-that-reached-the-database",
        r#"requestoutcome:"Reached Database""#,
    ),
    starter(
        "kubernetes-pod-shells",
        "@objectRef.resource:pods @objectRef.subresource:exec",
    ),
];

/// Whether `id` is a starter's (`isSecurityHuntLibraryId`).
pub fn is_library_id(id: &str) -> bool {
    SECURITY_HUNT_LIBRARY.iter().any(|entry| entry.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_starter_is_found_by_its_own_id_only() {
        assert!(is_library_id("encoded-powershell"));
        assert!(!is_library_id("Encoded-PowerShell"));
        assert!(!is_library_id(""));
        let mut ids: Vec<&str> = SECURITY_HUNT_LIBRARY.iter().map(|entry| entry.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), SECURITY_HUNT_LIBRARY.len());
    }
}
