//! Pending invitee profile withholding, relation filter narrowing, and shown-value sort ordering
//! (Node's `PendingInviteeProfiles`, #9823, #9895, #10175).
//!
//! Until an invited user accepts an invitation to one of the reader's projects, a read through a
//! relation to `User` withholds the user's account profile (`name`, `profilePictureId`,
//! `twoFactorAuthEnabled`), replaces `name` with `TeamMember.inviteeName` (or `null`) and `email`
//! with `TeamMember.inviteeEmail` (when recorded on the invitation), and never leaks `User`
//! account dates (`createdAt`, `updatedAt`, `deletedAt`, `version`) through a relation.

use crate::props::{DbError, InteractionProps, UserType};
use crate::query::{quote_ident, ParamBinder, SqlParam};
use crate::service::PgRow;
use chrono::{DateTime, Utc};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The table holding user accounts.
pub const USER_TABLE_NAME: &str = "User";

/// User account date/version columns withheld through relations for non-root/non-master-admin
/// callers (`ACCOUNT_DATE_COLUMNS`).
pub const ACCOUNT_DATE_COLUMNS: &[&str] = &["createdAt", "updatedAt", "deletedAt", "version"];

/// User profile columns shown through a relation only once the person has accepted an invitation
/// in one of the reader's projects (`PROFILE_COLUMNS_SHOWN_ONCE_JOINED`).
pub const PROFILE_COLUMNS_SHOWN_ONCE_JOINED: &[&str] =
    &["name", "profilePictureId", "twoFactorAuthEnabled"];

/// The email column on `User` (`ADDRESS_COLUMN`).
pub const ADDRESS_COLUMN: &str = "email";

/// User columns whose relation sort order must reflect the values shown to the reader
/// (`COLUMNS_ORDERED_AS_SHOWN`).
pub const COLUMNS_ORDERED_AS_SHOWN: &[&str] =
    &["name", "profilePictureId", "twoFactorAuthEnabled", "email"];

/// Refusal message when a non-root/non-master-admin caller accesses `User` account dates through
/// a relation (`ACCOUNT_DATES_THROUGH_RELATION_REFUSED_MESSAGE`).
pub const ACCOUNT_DATES_THROUGH_RELATION_REFUSED_MESSAGE: &str = "A person's account dates are theirs, so a list cannot be filtered or ordered by them. Filter or order by the record's own dates instead.";

/// Identity of the reader for pending-invitee checks (`ProfileReader`):
/// - a signed-in user (whose projects are every project they have a live `TeamMember` row in), or
/// - a project principal (API key, workflow, or read audience, whose single project is itself).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileReader {
    /// Signed-in user ID.
    User(Uuid),
    /// Project ID (API key, workflow, or read audience).
    Project(Uuid),
}

impl ProfileReader {
    /// Returns the UUID bound as the reader parameter in SQL queries.
    pub const fn param_uuid(self) -> Uuid {
        match self {
            Self::User(uid) => uid,
            Self::Project(pid) => pid,
        }
    }
}

/// What a reader sees in place of a pending invitee's real profile (`WithheldProfile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithheldProfile {
    /// Name typed by the inviter on `TeamMember.inviteeName`, if any.
    pub invitee_name: Option<String>,
    /// Email address recorded on `TeamMember.inviteeEmail`, if any.
    pub invitee_email: Option<String>,
}

/// One live `TeamMember` row considered when resolving withheld profiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MembershipRecord {
    /// Invited/member user ID.
    pub user_id: Uuid,
    /// Project ID of the membership.
    pub project_id: Uuid,
    /// Whether the invitation has been accepted.
    pub has_accepted_invitation: bool,
    /// Optional inviter-supplied name.
    pub invitee_name: Option<String>,
    /// Optional inviter-supplied email.
    pub invitee_email: Option<String>,
    /// Invitation creation timestamp (ISO-8601 string).
    pub created_at: Option<String>,
}

/// The project a `ReadAudience` run reads for: explicitly passed, or carried on `props`.
fn effective_audience_project(
    props: &InteractionProps,
    audience_project_id: Option<Uuid>,
) -> Option<Uuid> {
    audience_project_id.or_else(|| props.audience().map(|audience| audience.project_id))
}

/// Whether `props` sees every profile without pending-invitee withholding or account-date blocking.
///
/// A `ReadAudience` run reads as root for a project's readers and never sees every profile
/// (matching Node's `PendingInviteeProfiles.seesEveryProfile`).
pub fn sees_every_profile(props: &InteractionProps) -> bool {
    props.reads_everything()
}

/// Like [`sees_every_profile`], accounting for an explicit `audience_project_id` as well as any
/// `ReadAudience` carried on `props`.
pub fn sees_every_profile_for_audience(
    props: &InteractionProps,
    audience_project_id: Option<Uuid>,
) -> bool {
    effective_audience_project(props, audience_project_id).is_none() && sees_every_profile(props)
}

/// Whether `(table_name, column)` is one of `User`'s account date/version columns.
pub fn is_account_date_column(table_name: &str, column: &str) -> bool {
    table_name == USER_TABLE_NAME && ACCOUNT_DATE_COLUMNS.contains(&column)
}

/// Refuses non-root/non-master-admin access to `User` account dates through a relation
/// (`PendingInviteeProfiles.assertMayReadThroughRelation`).
pub fn assert_may_read_through_relation(
    related_table: &PgTableDescriptor,
    column: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if sees_every_profile(props) || !is_account_date_column(related_table.table_name, column) {
        return Ok(());
    }
    Err(DbError::NotAuthorized(
        ACCOUNT_DATES_THROUGH_RELATION_REFUSED_MESSAGE.to_string(),
    ))
}

/// Returns the signed-in reader's user ID when the caller is a person (never for API keys,
/// workflows, public callers, or `ReadAudience` runs).
pub fn reader_user_id(props: &InteractionProps, audience_project_id: Option<Uuid>) -> Option<Uuid> {
    if effective_audience_project(props, audience_project_id).is_some()
        || matches!(
            props.user_type,
            UserType::Api | UserType::Workflow | UserType::Public
        )
    {
        return None;
    }
    props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
}

/// Returns the preferred project ID for invitation tie-breaking (audience project, branch project
/// on a multi-tenant read, or request `tenant_id`).
pub fn reader_project_id(
    props: &InteractionProps,
    branch_project: Option<Uuid>,
    audience_project_id: Option<Uuid>,
) -> Option<Uuid> {
    effective_audience_project(props, audience_project_id)
        .or(branch_project)
        .or_else(|| {
            props
                .normalized_tenant_id()
                .and_then(|id| Uuid::parse_str(&id).ok())
        })
}

/// Resolves the `ProfileReader` for pending-invitee SQL narrowing, sorting, and hydration.
pub fn profile_reader(
    props: &InteractionProps,
    branch_project: Option<Uuid>,
    audience_project_id: Option<Uuid>,
) -> Option<ProfileReader> {
    if let Some(uid) = reader_user_id(props, audience_project_id) {
        return Some(ProfileReader::User(uid));
    }
    reader_project_id(props, branch_project, audience_project_id).map(ProfileReader::Project)
}

/// Returns `true` when `filter` on a related `User` targets any profile column withheld until
/// invitation acceptance (`name`, `profilePictureId`, `twoFactorAuthEnabled`).
pub fn filter_targets_profile_columns(filter: &Map<String, Value>) -> bool {
    filter
        .keys()
        .any(|col| PROFILE_COLUMNS_SHOWN_ONCE_JOINED.contains(&col.as_str()))
}

fn reader_projects_sql(
    reader: ProfileReader,
    reader_param: &str,
    binder: &mut ParamBinder,
) -> String {
    match reader {
        ProfileReader::User(_) => {
            let alias = binder.next_alias("rpm");
            format!(
                "SELECT {alias}.\"projectId\" FROM \"TeamMember\" {alias} WHERE {alias}.\"userId\" = {reader_param} AND {alias}.\"deletedAt\" IS NULL"
            )
        }
        ProfileReader::Project(_) => reader_param.to_string(),
    }
}

/// Parameterized SQL subquery yielding user IDs who are pending-only invitees for `reader`
/// (`PendingInviteeProfiles.getPendingPeopleSql`).
pub fn pending_people_sql(reader: ProfileReader, binder: &mut ParamBinder) -> String {
    let reader_param = binder.push(SqlParam::Uuid(reader.param_uuid()));
    let pending = binder.next_alias("pip");
    let accepted = binder.next_alias("pia");
    let pending_projects = reader_projects_sql(reader, &reader_param, binder);
    let accepted_projects = reader_projects_sql(reader, &reader_param, binder);
    let not_the_reader = match reader {
        ProfileReader::User(_) => format!(" AND {pending}.\"userId\" <> {reader_param}"),
        ProfileReader::Project(_) => String::new(),
    };

    format!(
        "SELECT {pending}.\"userId\" FROM \"TeamMember\" {pending} WHERE {pending}.\"hasAcceptedInvitation\" = false AND {pending}.\"deletedAt\" IS NULL AND {pending}.\"projectId\" IN ({pending_projects}) AND NOT EXISTS (SELECT 1 FROM \"TeamMember\" {accepted} WHERE {accepted}.\"userId\" = {pending}.\"userId\" AND {accepted}.\"hasAcceptedInvitation\" = true AND {accepted}.\"deletedAt\" IS NULL AND {accepted}.\"projectId\" IN ({accepted_projects})){not_the_reader}"
    )
}

/// Parameterized SQL boolean condition excluding pending-only invitees for `reader`
/// (`PendingInviteeProfiles.getNotPendingCondition`).
pub fn not_pending_sql(alias: &str, reader: ProfileReader, binder: &mut ParamBinder) -> String {
    let pending = pending_people_sql(reader, binder);
    format!("({alias}.\"_id\" NOT IN ({pending}))")
}

/// Parameterized SQL scalar subquery returning the inviter-typed name for a pending person,
/// preferring `preferred_project_id` and then the newest invitation (`getTypedNameSql`).
pub fn typed_name_sql(
    person_id_sql: &str,
    reader: ProfileReader,
    preferred_project_id: Option<Uuid>,
    binder: &mut ParamBinder,
) -> String {
    let reader_param = binder.push(SqlParam::Uuid(reader.param_uuid()));
    let typed = binder.next_alias("pit");
    let projects = reader_projects_sql(reader, &reader_param, binder);
    let request_first = match preferred_project_id {
        Some(pid) => {
            let pref = binder.push(SqlParam::Uuid(pid));
            format!("CASE WHEN {typed}.\"projectId\" = {pref} THEN 0 ELSE 1 END, ")
        }
        None => String::new(),
    };
    let trimmed = format!("BTRIM({typed}.\"inviteeName\")");

    format!(
        "(SELECT {trimmed} FROM \"TeamMember\" {typed} WHERE {typed}.\"userId\" = {person_id_sql} AND {typed}.\"hasAcceptedInvitation\" = false AND {typed}.\"deletedAt\" IS NULL AND {typed}.\"projectId\" IN ({projects}) AND COALESCE({trimmed}, '') <> '' ORDER BY {request_first}{typed}.\"createdAt\" DESC LIMIT 1)"
    )
}

/// Parameterized SQL scalar subquery returning the invited email address for a pending person,
/// preferring `preferred_project_id` and then the newest invitation (`getInvitedAddressSql`).
pub fn invited_address_sql(
    person_id_sql: &str,
    reader: ProfileReader,
    preferred_project_id: Option<Uuid>,
    binder: &mut ParamBinder,
) -> String {
    let reader_param = binder.push(SqlParam::Uuid(reader.param_uuid()));
    let invited = binder.next_alias("pii");
    let projects = reader_projects_sql(reader, &reader_param, binder);
    let request_first = match preferred_project_id {
        Some(pid) => {
            let pref = binder.push(SqlParam::Uuid(pid));
            format!("CASE WHEN {invited}.\"projectId\" = {pref} THEN 0 ELSE 1 END, ")
        }
        None => String::new(),
    };
    let trimmed = format!("BTRIM({invited}.\"inviteeEmail\")");

    format!(
        "(SELECT {trimmed} FROM \"TeamMember\" {invited} WHERE {invited}.\"userId\" = {person_id_sql} AND {invited}.\"hasAcceptedInvitation\" = false AND {invited}.\"deletedAt\" IS NULL AND {invited}.\"projectId\" IN ({projects}) AND COALESCE({trimmed}, '') <> '' ORDER BY {request_first}{invited}.\"createdAt\" DESC LIMIT 1)"
    )
}

/// Parameterized SQL expression evaluating to the email address shown to `reader` for the `User`
/// row aliased as `alias` (`getShownAddressSql`).
pub fn shown_address_sql(
    alias: &str,
    reader: ProfileReader,
    preferred_project_id: Option<Uuid>,
    binder: &mut ParamBinder,
) -> String {
    let person_id = format!("{alias}.\"_id\"");
    let own_email = format!("{alias}.\"email\"");
    let pending = pending_people_sql(reader, binder);
    let invited = invited_address_sql(&person_id, reader, preferred_project_id, binder);
    format!("(CASE WHEN {person_id} IN ({pending}) THEN COALESCE({invited}, {own_email}) ELSE {own_email} END)")
}

/// Parameterized SQL sort value expression for a related `User` profile/address column, matching
/// what the reader sees in the rows (`PendingInviteeProfiles.getOrderedValueSql`).
pub fn ordered_value_sql(
    alias: &str,
    column: &str,
    reader: ProfileReader,
    preferred_project_id: Option<Uuid>,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let person_id = format!("{alias}.\"_id\"");
    let own = format!("{alias}.{}", quote_ident(column)?);
    let pending = pending_people_sql(reader, binder);
    let is_pending = format!("{person_id} IN ({pending})");

    let shown = if column == "name" {
        let typed = typed_name_sql(&person_id, reader, preferred_project_id, binder);
        let invited = invited_address_sql(&person_id, reader, preferred_project_id, binder);
        let address = format!("COALESCE({invited}, {alias}.\"email\")");
        format!("COALESCE({typed}, {address})")
    } else if column == ADDRESS_COLUMN {
        let invited = invited_address_sql(&person_id, reader, preferred_project_id, binder);
        format!("COALESCE({invited}, {alias}.\"email\")")
    } else {
        "NULL".to_string()
    };

    Ok(format!(
        "(CASE WHEN {is_pending} THEN {shown} ELSE {own} END)"
    ))
}

/// Resolves the map of pending-only user IDs to their [`WithheldProfile`] from live `TeamMember`
/// rows within the reader's projects.
pub fn resolve_withheld_profiles(
    memberships: &[MembershipRecord],
    reader_user_id: Option<Uuid>,
    preferred_project_id: Option<Uuid>,
) -> HashMap<Uuid, WithheldProfile> {
    let mut accepted_users: HashSet<Uuid> = HashSet::new();
    for row in memberships {
        if row.has_accepted_invitation {
            accepted_users.insert(row.user_id);
        }
    }

    let mut pending_by_user: HashMap<Uuid, Vec<&MembershipRecord>> = HashMap::new();
    for row in memberships {
        if row.has_accepted_invitation
            || accepted_users.contains(&row.user_id)
            || reader_user_id == Some(row.user_id)
        {
            continue;
        }
        pending_by_user.entry(row.user_id).or_default().push(row);
    }

    let mut withheld = HashMap::with_capacity(pending_by_user.len());
    for (user_id, mut rows) in pending_by_user {
        rows.sort_by(|a, b| {
            let a_pref = u8::from(preferred_project_id == Some(a.project_id));
            let b_pref = u8::from(preferred_project_id == Some(b.project_id));
            b_pref.cmp(&a_pref).then_with(|| {
                compare_timestamps_desc(a.created_at.as_deref(), b.created_at.as_deref())
            })
        });

        let invitee_name = rows.iter().find_map(|r| {
            r.invitee_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
        let invitee_email = rows.iter().find_map(|r| {
            r.invitee_email
                .as_deref()
                .map(str::trim)
                .filter(|s| is_valid_email(s))
                .map(str::to_string)
        });

        withheld.insert(
            user_id,
            WithheldProfile {
                invitee_name,
                invitee_email,
            },
        );
    }

    withheld
}

/// Redacts a single hydrated `User` relation row in place (`PendingInviteeProfiles.withholdFromPerson`):
/// - The reader reading themselves keeps all fields.
/// - Account date/version columns (`createdAt`, `updatedAt`, `deletedAt`, `version`) are stripped
///   for every other person.
/// - For a pending-only invitee, `name` is replaced with `inviteeName` (or `null`), `email` is
///   replaced with `inviteeEmail` (when present and non-null), and `profilePictureId` and
///   `twoFactorAuthEnabled` are withheld as `null`.
pub fn withhold_from_person(
    person_id: Uuid,
    person: &mut PgRow,
    reader_user_id: Option<Uuid>,
    withheld: &HashMap<Uuid, WithheldProfile>,
) {
    if reader_user_id == Some(person_id) {
        return;
    }

    for col in ACCOUNT_DATE_COLUMNS {
        person.remove(*col);
    }

    let Some(profile) = withheld.get(&person_id) else {
        return;
    };

    if person.contains_key("name") {
        let replacement = profile
            .invitee_name
            .as_ref()
            .map_or(Value::Null, |name| Value::String(name.clone()));
        person.insert("name".to_string(), replacement);
    }

    if let Some(existing_email) = person.get(ADDRESS_COLUMN) {
        if !existing_email.is_null() {
            if let Some(invited_email) = &profile.invitee_email {
                person.insert(
                    ADDRESS_COLUMN.to_string(),
                    Value::String(invited_email.clone()),
                );
            }
        }
    }

    for col in PROFILE_COLUMNS_SHOWN_ONCE_JOINED {
        if *col != "name" && person.contains_key(*col) {
            person.insert((*col).to_string(), Value::Null);
        }
    }
}

fn compare_timestamps_desc(a: Option<&str>, b: Option<&str>) -> std::cmp::Ordering {
    let pa = a
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc));
    let pb = b
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc));
    match (pa, pb) {
        (Some(ta), Some(tb)) => tb.cmp(&ta),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => b.cmp(&a),
    }
}

fn is_valid_email(raw: &str) -> bool {
    if raw.is_empty() || raw.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = raw.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use serde_json::json;

    const U_READER: Uuid = Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0001);
    const U_PENDING: Uuid = Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0002);
    const U_ACCEPTED: Uuid = Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0003);
    const U_STRANGER: Uuid = Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0004);
    const P1: Uuid = Uuid::from_u128(0x2222_0000_0000_4000_8000_0000_0000_0001);
    const P2: Uuid = Uuid::from_u128(0x2222_0000_0000_4000_8000_0000_0000_0002);

    #[test]
    fn account_date_blocking_and_audience_bypass_rules() -> Result<(), Box<dyn std::error::Error>> {
        let user_table = find_table("User").ok_or("User")?;
        let incident_table = find_table("Incident").ok_or("Incident")?;

        let root = InteractionProps::root();
        let master = InteractionProps {
            is_master_admin: true,
            ..InteractionProps::default()
        };
        let member = InteractionProps {
            user_id: Some(U_READER.to_string()),
            tenant_id: Some(P1.to_string()),
            ..InteractionProps::default()
        };

        assert!(sees_every_profile(&root));
        assert!(sees_every_profile(&master));
        assert!(!sees_every_profile(&member));
        // ReadAudience reads as root for a project audience and MUST NOT bypass withholding,
        // whether the audience project is passed explicitly or carried on `props.read_audience`.
        assert!(!sees_every_profile_for_audience(&root, Some(P1)));
        assert!(sees_every_profile_for_audience(&root, None));
        let audience_props = crate::read_audience::ReadAudience {
            project_id: P1,
            ..crate::read_audience::ReadAudience::default()
        }
        .read_props();
        assert!(!sees_every_profile(&audience_props));
        assert!(!sees_every_profile_for_audience(&audience_props, None));
        assert_eq!(reader_user_id(&audience_props, None), None);
        assert_eq!(
            profile_reader(&audience_props, None, None),
            Some(ProfileReader::Project(P1))
        );
        assert_eq!(reader_project_id(&audience_props, None, None), Some(P1));
        assert!(
            assert_may_read_through_relation(user_table, "createdAt", &audience_props).is_err()
        );

        for col in ACCOUNT_DATE_COLUMNS {
            assert!(is_account_date_column("User", col));
            assert!(!is_account_date_column("Incident", col));
            assert_may_read_through_relation(user_table, col, &root)?;
            assert_may_read_through_relation(user_table, col, &master)?;
            assert_may_read_through_relation(incident_table, col, &member)?;
            let err = assert_may_read_through_relation(user_table, col, &member)
                .err()
                .ok_or("expected account date refusal")?;
            assert_eq!(
                err.to_string(),
                ACCOUNT_DATES_THROUGH_RELATION_REFUSED_MESSAGE
            );
        }
        assert_may_read_through_relation(user_table, "name", &member)?;
        Ok(())
    }

    #[test]
    fn resolve_withheld_profiles_handles_acceptance_self_and_project_preference() {
        let memberships = vec![
            // Pending in P1 (older) and P2 (newer)
            MembershipRecord {
                user_id: U_PENDING,
                project_id: P1,
                has_accepted_invitation: false,
                invitee_name: Some("  Preferred Name ".to_string()),
                invitee_email: Some("invited-p1@example.com".to_string()),
                created_at: Some("2026-01-01T00:00:00Z".to_string()),
            },
            MembershipRecord {
                user_id: U_PENDING,
                project_id: P2,
                has_accepted_invitation: false,
                invitee_name: Some("Newer Name".to_string()),
                invitee_email: Some("not-an-email".to_string()),
                created_at: Some("2026-06-01T00:00:00Z".to_string()),
            },
            // Accepted in P1, still pending in P2 -> NOT withheld
            MembershipRecord {
                user_id: U_ACCEPTED,
                project_id: P1,
                has_accepted_invitation: true,
                invitee_name: None,
                invitee_email: None,
                created_at: Some("2026-01-01T00:00:00Z".to_string()),
            },
            MembershipRecord {
                user_id: U_ACCEPTED,
                project_id: P2,
                has_accepted_invitation: false,
                invitee_name: Some("Should Ignore".to_string()),
                invitee_email: Some("ignore@example.com".to_string()),
                created_at: Some("2026-06-01T00:00:00Z".to_string()),
            },
            // Reader themselves pending -> never withheld from themselves
            MembershipRecord {
                user_id: U_READER,
                project_id: P1,
                has_accepted_invitation: false,
                invitee_name: Some("Self".to_string()),
                invitee_email: Some("self@example.com".to_string()),
                created_at: Some("2026-01-01T00:00:00Z".to_string()),
            },
        ];

        // With preferred_project = P1, P1's inviteeName wins over newer P2.
        let with_pref = resolve_withheld_profiles(&memberships, Some(U_READER), Some(P1));
        assert_eq!(with_pref.len(), 1);
        assert_eq!(
            with_pref.get(&U_PENDING),
            Some(&WithheldProfile {
                invitee_name: Some("Preferred Name".to_string()),
                invitee_email: Some("invited-p1@example.com".to_string()),
            })
        );
        assert!(!with_pref.contains_key(&U_ACCEPTED));
        assert!(!with_pref.contains_key(&U_READER));
        assert!(!with_pref.contains_key(&U_STRANGER));

        // Without preferred_project, newest invitation (P2) wins for name, while P1's valid email
        // is still picked over P2's invalid invitee_email.
        let no_pref = resolve_withheld_profiles(&memberships, Some(U_READER), None);
        assert_eq!(
            no_pref.get(&U_PENDING),
            Some(&WithheldProfile {
                invitee_name: Some("Newer Name".to_string()),
                invitee_email: Some("invited-p1@example.com".to_string()),
            })
        );
    }

    #[test]
    fn withhold_from_person_redacts_pending_and_strips_account_dates_for_others() {
        let mut withheld = HashMap::new();
        withheld.insert(
            U_PENDING,
            WithheldProfile {
                invitee_name: Some("Typed Name".to_string()),
                invitee_email: Some("invited@example.com".to_string()),
            },
        );

        let sample = || {
            json!({
                "_id": U_PENDING.to_string(),
                "name": "Real Account Name",
                "email": "changed-personal@example.com",
                "profilePictureId": "33333333-3333-4333-8333-333333333333",
                "twoFactorAuthEnabled": true,
                "createdAt": "2026-01-01T00:00:00Z",
                "updatedAt": "2026-02-01T00:00:00Z",
                "deletedAt": null,
                "version": 4
            })
            .as_object()
            .cloned()
            .unwrap_or_default()
        };

        // Pending invitee: profile withheld, email & name replaced, account dates removed.
        let mut pending_row = sample();
        withhold_from_person(U_PENDING, &mut pending_row, Some(U_READER), &withheld);
        assert_eq!(pending_row.get("name"), Some(&json!("Typed Name")));
        assert_eq!(
            pending_row.get("email"),
            Some(&json!("invited@example.com"))
        );
        assert_eq!(pending_row.get("profilePictureId"), Some(&Value::Null));
        assert_eq!(pending_row.get("twoFactorAuthEnabled"), Some(&Value::Null));
        for col in ACCOUNT_DATE_COLUMNS {
            assert!(!pending_row.contains_key(*col), "{col} must be stripped");
        }

        // Accepted teammate: real profile kept, account dates still removed.
        let mut accepted_row = sample();
        withhold_from_person(U_ACCEPTED, &mut accepted_row, Some(U_READER), &withheld);
        assert_eq!(accepted_row.get("name"), Some(&json!("Real Account Name")));
        assert_eq!(
            accepted_row.get("email"),
            Some(&json!("changed-personal@example.com"))
        );
        assert_eq!(accepted_row.get("twoFactorAuthEnabled"), Some(&json!(true)));
        for col in ACCOUNT_DATE_COLUMNS {
            assert!(!accepted_row.contains_key(*col), "{col} must be stripped");
        }

        // Self-read: everything kept, including account dates.
        let mut self_row = sample();
        withhold_from_person(U_READER, &mut self_row, Some(U_READER), &withheld);
        assert_eq!(self_row.get("name"), Some(&json!("Real Account Name")));
        assert_eq!(
            self_row.get("createdAt"),
            Some(&json!("2026-01-01T00:00:00Z"))
        );
        assert_eq!(self_row.get("version"), Some(&json!(4)));
    }

    #[test]
    fn sql_builders_emit_parameterized_pending_conditions_and_sort_expressions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut binder = ParamBinder::new();
        let cond = not_pending_sql("r0", ProfileReader::User(U_READER), &mut binder);
        assert!(cond.contains("r0.\"_id\" NOT IN (SELECT"));
        assert!(cond.contains("\"hasAcceptedInvitation\" = false"));
        assert!(cond.contains("<> $1"));

        let mut binder_addr = ParamBinder::new();
        let shown = shown_address_sql("r0", ProfileReader::Project(P1), Some(P1), &mut binder_addr);
        assert!(shown.contains("COALESCE("));
        assert!(shown.contains("\"inviteeEmail\""));
        assert!(shown.contains("r0.\"email\""));

        let mut binder_sort = ParamBinder::new();
        let name_ord = ordered_value_sql(
            "r0",
            "name",
            ProfileReader::User(U_READER),
            Some(P1),
            &mut binder_sort,
        )?;
        assert!(name_ord.contains("\"inviteeName\""));
        assert!(name_ord.contains("\"inviteeEmail\""));
        assert!(name_ord.contains("ELSE r0.\"name\""));

        let mut binder_pic = ParamBinder::new();
        let pic_ord = ordered_value_sql(
            "r0",
            "profilePictureId",
            ProfileReader::Project(P1),
            None,
            &mut binder_pic,
        )?;
        assert!(pic_ord.contains("THEN NULL ELSE r0.\"profilePictureId\""));
        Ok(())
    }
}
