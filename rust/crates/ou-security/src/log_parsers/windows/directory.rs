//! What a domain controller writes when somebody takes over or weakens its domain (#14351): an
//! account policy, a trust, a group policy or a link to one changed, the password hashes copied,
//! and a service ticket whose cipher can be cracked. The fields bear the names that Windows' own
//! event provider gives them.

use super::{
    by_whom, common_name_of, is_machine_account, is_service_account, js_lower,
    read_remote_ip_address, with_domain, OcsfSeverity, WindowsEvent, WindowsEventReading,
    AUTHORIZE_SESSION, ENTITY_MANAGEMENT,
};

/// The right to copy the directory with its secrets (`DS-Replication-Get-Changes-All`), as the
/// properties of event 4662 name it.
pub(super) const COPY_SECRETS_RIGHT: &str = "1131f6ad-9c07-11d1-f79f-00c04fc2dcd2";
/// RC4: the cipher of a service ticket that its account's password can be cracked from.
pub(super) const RC4_TICKET: &str = "0x17";
/// The directory's class of a group policy.
pub(super) const GROUP_POLICY_CLASS: &str = "groupPolicyContainer";
/// The attribute that links group policies to a domain, a site or an organizational unit.
pub(super) const GROUP_POLICY_LINKS: &str = "gPLink";

/// The policies that every domain is made with, by their names in the directory.
const FIRST_POLICIES: [(&str, &str); 2] = [
    (
        "{31B2F340-016D-11D2-945F-00C04FB984F9}",
        "Default Domain Policy",
    ),
    (
        "{6AC1786C-016F-11D2-945F-00C04FB984F9}",
        "Default Domain Controllers Policy",
    ),
];

/// A change of the domain itself: what changed, where, and by whom unless the system did it.
fn domain_change(
    event: &WindowsEvent<'_>,
    activity: &str,
    what: &str,
    resource: String,
    technique: &str,
) -> WindowsEventReading {
    let subject = event.field("SubjectUserName");
    let principal = if is_service_account(&subject) {
        String::new()
    } else {
        subject
    };
    WindowsEventReading {
        class_uid: ENTITY_MANAGEMENT,
        activity_name: activity.to_owned(),
        status_name: "Success".to_owned(),
        severity: OcsfSeverity::Medium,
        message: format!("{what} on {}{}", event.host(), by_whom(&principal)),
        principal_user: principal,
        principal_host: event.computer.to_owned(),
        target_resource: resource,
        mitre_tactics: vec!["TA0004".to_owned(), "TA0112".to_owned()],
        mitre_techniques: vec![technique.to_owned()],
        ..WindowsEventReading::default()
    }
}

/// 4739: the password, lockout or logoff policy of a domain, or of a machine's own accounts.
pub(super) fn account_policy_changed(event: &WindowsEvent<'_>) -> WindowsEventReading {
    let policy = event.field("DomainPolicyChanged");
    let domain = event.field("DomainName");
    let policy = if policy.is_empty() {
        "Account Policy"
    } else {
        policy.as_str()
    };
    let what = if domain.is_empty() {
        format!("{policy} changed")
    } else {
        format!("{policy} of {domain} changed")
    };
    domain_change(event, "Update", &what, domain, "T1484")
}

/// 4706, 4707 and 4716: a trust to another domain.
pub(super) fn trust_changed(
    event: &WindowsEvent<'_>,
    activity: &str,
    verb: &str,
) -> WindowsEventReading {
    let domain = event.first_field(&["DomainName", "DomainSid"]);
    let what = if domain.is_empty() {
        format!("Trust to another domain {verb}")
    } else {
        format!("Trust to {domain} {verb}")
    };
    domain_change(event, activity, &what, domain, "T1484.002")
}

/// 5136, 5137 and 5141: of all objects of the directory, the group policies and what they are
/// linked to.
pub(super) fn group_policy_changed(
    event: &WindowsEvent<'_>,
    activity: &str,
    verb: &str,
) -> Option<WindowsEventReading> {
    let object = event.field("ObjectDN");
    let attribute = event.field("AttributeLDAPDisplayName");
    let what = if event
        .field("ObjectClass")
        .eq_ignore_ascii_case(GROUP_POLICY_CLASS)
    {
        let name = common_name_of(&object);
        let name = FIRST_POLICIES
            .iter()
            .find(|(guid, _)| name.eq_ignore_ascii_case(guid))
            .map_or(name.as_str(), |(_, title)| title);
        if attribute.is_empty() {
            format!("Group policy {name} {verb}")
        } else {
            format!("Group policy {name} {verb} ({attribute})")
        }
    } else if attribute.eq_ignore_ascii_case(GROUP_POLICY_LINKS) {
        format!("Group policies linked to {object} changed")
    } else {
        return None;
    };
    Some(domain_change(event, activity, &what, object, "T1484.001"))
}

/// 4769: of all service tickets, those in RC4 for an account whose password a person chose. One
/// is everyday where a service still asks for it; many at once are how passwords are cracked.
/// Computers, and the accounts Windows makes up the passwords of, end in `$`.
pub(super) fn crackable_ticket(event: &WindowsEvent<'_>) -> Option<WindowsEventReading> {
    let service = event.field("ServiceName");
    if !event
        .field("TicketEncryptionType")
        .eq_ignore_ascii_case(RC4_TICKET)
        || is_machine_account(&service)
        || js_lower(&service).starts_with("krbtgt")
    {
        return None;
    }
    let asked_by = event.field("TargetUserName");
    let user = asked_by
        .rsplit_once('@')
        .map_or(asked_by.as_str(), |(user, _)| user);
    let ip = read_remote_ip_address(&event.field("IpAddress"));
    let from = if ip.is_empty() {
        String::new()
    } else {
        format!(" from {ip}")
    };
    Some(WindowsEventReading {
        class_uid: AUTHORIZE_SESSION,
        activity_name: "Service Ticket".to_owned(),
        status_name: "Success".to_owned(),
        severity: OcsfSeverity::Low,
        message: format!(
            "Service ticket for {service} in RC4, which can be cracked, requested on {}{}{from}",
            event.host(),
            by_whom(user)
        ),
        principal_user: user.to_owned(),
        principal_ip: ip,
        target_host: event.computer.to_owned(),
        target_user: service,
        ..WindowsEventReading::default()
    })
}

/// 4662: of all uses of the directory, a copy of it with the password hashes. Two do so all day
/// and are left out: the domain controllers, which copy it from each other, and Microsoft Entra
/// Connect, which makes itself an account named `MSOL_` and more for it.
pub(super) fn directory_copied(event: &WindowsEvent<'_>) -> Option<WindowsEventReading> {
    let user = event.field("SubjectUserName");
    if !js_lower(&event.field("Properties")).contains(COPY_SECRETS_RIGHT)
        || is_machine_account(&user)
        || js_lower(&user).starts_with("msol_")
    {
        return None;
    }
    let who = if user.is_empty() {
        "Someone".to_owned()
    } else {
        with_domain(&user, &event.field("SubjectDomainName"))
    };
    Some(WindowsEventReading {
        class_uid: ENTITY_MANAGEMENT,
        activity_name: "Read".to_owned(),
        status_name: "Success".to_owned(),
        severity: OcsfSeverity::High,
        message: format!(
            "{who} asked {} for a copy of the directory with its password hashes",
            event.host()
        ),
        principal_user: user,
        target_host: event.computer.to_owned(),
        target_resource: event.field("ObjectName"),
        mitre_tactics: vec!["TA0006".to_owned()],
        mitre_techniques: vec!["T1003.006".to_owned()],
        ..WindowsEventReading::default()
    })
}
