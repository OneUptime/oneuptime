//! The people and groups of a project's SCIM connection: whom it sees, and what it may do to them
//! (Node's `SCIM.ts`, `ProjectSCIMAccountPolicy` and `SCIMGroupMatch`).
//!
//! A person of a connection is an account it keeps a record of (`ProjectSCIMUser`: what the
//! identity provider sent, and whether it has them active), or a member of the project the
//! identity provider has not written yet - invited by hand, or before the connection was made. An
//! id of anybody else is nobody's here, whatever else it is.
//!
//! What an identity provider is told of a person is what it sent, never what their OneUptime
//! account says of them: whether an address has an account elsewhere on the server, and whose it
//! is, is not the project's to learn.
//!
//! Teams and memberships are written through [`PgService`] with every hook of theirs, as when
//! somebody changes them by hand: whoever loses a team loses what it let them do at once, and
//! whoever leaves the project leaves its on-call duties, ownerships and settings.

use crate::license::LicenseProvider;
use crate::new_account::tell_of_new_account;
use crate::pg_scim::{
    cap_scim_name, db_fail, parse_uuid_or_not_found, password_hash_fail, scim_email_update_by,
    slug_for, PgScimConnection, PgScimStore, PROJECT_AUTO_DEPROVISION_DISABLED,
    PROJECT_AUTO_PROVISION_DISABLED,
};
use crate::scim::{
    comparable_user_id, extract_scim_account_email, extract_scim_account_name,
    extract_scim_phone_number, format_iso_millis, hyphenated_uuid, is_same_scim_name,
    listed_member_ids, merge_scim_user_attributes, plan_scim_group_patch, requested_user_active,
    scim_group_patch_below_plan, ScimFailure, ScimFilterTerm, ScimGroupPatchAction,
    ScimUpdateBelowPlan, PROJECT_GROUP_NOT_FOUND, PROJECT_USER_NOT_FOUND, SCIM_GROUP_SCHEMA,
    SCIM_USER_SCHEMA, UNASSIGNED_TEAM_NAME,
};
use crate::scim_log::{
    address_step, changes_step, profile_step, BELOW_PLAN_STEP, GROUPS_DECIDE_STEP,
    REMOVES_NOBODY_STEP,
};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ou_auth::crypto_tokens::PasswordHash;
use ou_db_pg::{find_table, DbError, DeleteBy, InteractionProps};
use ou_model_hooks::account_addresses::cloud_account_refusal;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// What an update of a team OneUptime keeps - Owners, Admin, Members, Unassigned - is told
/// (`TeamService.onBeforeUpdate`).
fn team_kept_message(name: &str) -> String {
    format!("{name} team cannot be updated because its a critical team for this project.")
}

/// What a delete of such a team is told.
const GROUP_KEPT_MESSAGE: &str = "This group cannot be deleted";

/// The columns a person is read with, in [`PersonRow`]'s order.
const PEOPLE_SQL: &str = r#"
    WITH people AS (
        SELECT "userId" AS id FROM "ProjectSCIMUser"
         WHERE "projectScimId" = $1 AND "deletedAt" IS NULL
        UNION
        SELECT "userId" FROM "TeamMember"
         WHERE "projectId" = $2 AND "deletedAt" IS NULL
    )
    SELECT u._id, u.email, u.name, u."companyPhoneNumber", u."createdAt", u."updatedAt",
           COALESCE(m."hasJoined", false),
           r._id IS NOT NULL, r."userName", r."externalId", r."isActive", r."scimAttributes",
           r."createdAt", r."updatedAt"
      FROM people
      JOIN "User" u ON u._id = people.id AND u."deletedAt" IS NULL
      LEFT JOIN "ProjectSCIMUser" r
        ON r."userId" = u._id AND r."projectScimId" = $1 AND r."deletedAt" IS NULL
      LEFT JOIN LATERAL (
          SELECT bool_or("hasAcceptedInvitation") AS "hasJoined", MIN("createdAt") AS since
            FROM "TeamMember"
           WHERE "projectId" = $2 AND "userId" = u._id AND "deletedAt" IS NULL
      ) m ON true
     WHERE $3::text IS NOT NULL"#;

/// The people a connection keeps a record of first, oldest first, then the members of the project
/// it has not written, by when they joined: an order that holds from one page to the next.
const PEOPLE_ORDER_SQL: &str = r#" ORDER BY r."createdAt" NULLS LAST, m.since, u._id"#;

type PersonRow = (
    Uuid,
    String,
    Option<String>,
    Option<String>,
    DateTime<Utc>,
    DateTime<Utc>,
    bool,
    bool,
    Option<String>,
    Option<String>,
    Option<bool>,
    Option<Value>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
);

/// Whom a read of a connection's people is about.
enum Lookup<'a> {
    Everybody,
    Id(Uuid),
    UserName(&'a str),
    ExternalId(&'a str),
}

/// A person of a connection.
#[derive(Debug, Clone)]
pub(crate) struct ScimPerson {
    /// The account's id, which the identity provider knows them by.
    pub(crate) id: Uuid,
    /// The address the account signs in with.
    email: String,
    name: Option<String>,
    phone: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    /// Whether they accepted an invitation into the project.
    has_joined: bool,
    /// What the identity provider sent of them; none for a member it has not written.
    record: Option<ScimRecord>,
}

#[derive(Debug, Clone)]
struct ScimRecord {
    user_name: Option<String>,
    external_id: Option<String>,
    is_active: bool,
    attributes: Map<String, Value>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl ScimPerson {
    fn of(row: PersonRow) -> Self {
        let (id, email, name, phone, created_at, updated_at, has_joined, ..) = row;
        let (.., is_recorded, user_name, external_id, is_active, attributes, made, written) = row;
        Self {
            id,
            record: is_recorded.then(|| ScimRecord {
                user_name,
                external_id,
                is_active: is_active != Some(false),
                attributes: match attributes {
                    Some(Value::Object(attributes)) => attributes,
                    _ => Map::new(),
                },
                created_at: made.unwrap_or(created_at),
                updated_at: written.unwrap_or(updated_at),
            }),
            email,
            name,
            phone,
            created_at,
            updated_at,
            has_joined,
        }
    }

    /// Whether the answer may show the account's own name and dates: only of a member who has
    /// joined the project, whom the identity provider has not written.
    fn shows_account(&self) -> bool {
        self.record.is_none() && self.has_joined
    }

    /// The person's SCIM attributes: what the identity provider sent, or for a member it has not
    /// written, what the project sees of them.
    fn attributes(&self) -> Map<String, Value> {
        if let Some(record) = &self.record {
            let mut sent = record.attributes.clone();
            for (key, value) in [
                ("userName", &record.user_name),
                ("externalId", &record.external_id),
            ] {
                match value {
                    Some(value) => sent.insert(key.to_string(), json!(value)),
                    None => sent.remove(key),
                };
            }
            return sent;
        }
        let mut seen = Map::from_iter([
            ("userName".to_string(), json!(self.email)),
            (
                "emails".to_string(),
                json!([{ "value": self.email, "type": "work", "primary": true }]),
            ),
        ]);
        if self.shows_account() {
            let local_part = self.email.split('@').next().unwrap_or_default();
            let name = self.name.as_deref().filter(|name| !name.is_empty());
            let name = name.unwrap_or(local_part);
            let mut parts = name.split_whitespace();
            let given = parts.next().unwrap_or_default();
            let family = parts.collect::<Vec<_>>().join(" ");
            seen.insert("displayName".to_string(), json!(name));
            seen.insert(
                "name".to_string(),
                json!({ "givenName": given, "familyName": family, "formatted": name }),
            );
            if let Some(phone) = &self.phone {
                let phone = json!([{ "value": phone, "type": "work", "primary": true }]);
                seen.insert("phoneNumbers".to_string(), phone);
            }
        }
        seen
    }

    /// The address the project sees: what the identity provider gave, else the account's.
    pub(crate) fn address(&self) -> String {
        let sent = Value::Object(self.attributes());
        extract_scim_account_email(&sent)
            .or_else(|| sent["userName"].as_str().map(str::to_string))
            .unwrap_or_else(|| self.email.clone())
    }

    fn is_active(&self) -> bool {
        self.record.as_ref().is_none_or(|record| record.is_active)
    }

    /// The SCIM user to answer with (`renderScimUser`).
    pub(crate) fn render(&self, base_url: &str) -> Value {
        let sent = Value::Object(self.attributes());
        let mut user = Map::from_iter([
            ("schemas".to_string(), json!([SCIM_USER_SCHEMA])),
            ("id".to_string(), json!(self.id)),
            ("active".to_string(), json!(self.is_active())),
        ]);
        let sent_text = |key: &str| sent[key].as_str().filter(|text| !text.is_empty());
        let user_name = sent_text("userName").map_or_else(|| self.address(), str::to_string);
        user.insert("userName".to_string(), json!(user_name));
        for key in ["externalId", "displayName"] {
            if let Some(text) = sent[key].as_str() {
                user.insert(key.to_string(), json!(text));
            }
        }
        if let Value::Object(name) = &sent["name"] {
            // A part that was cleared is `null`.
            let mut name = name.clone();
            name.retain(|_, part| !part.is_null());
            if !name.contains_key("formatted") {
                if let Some(formatted) = extract_scim_account_name(&json!({ "name": name })) {
                    name.insert("formatted".to_string(), json!(formatted));
                }
            }
            if !name.is_empty() {
                user.insert("name".to_string(), Value::Object(name));
            }
        }
        for key in ["emails", "phoneNumbers"] {
            if sent[key].as_array().is_some_and(|sent| !sent.is_empty()) {
                user.insert(key.to_string(), sent[key].clone());
            }
        }
        // One whose addresses were never sent has the one they sign in with; one whose addresses
        // were taken away has none.
        if sent.get("emails").is_none() {
            if let Some(address) = extract_scim_account_email(&sent) {
                let emails = json!([{ "value": address, "type": "work", "primary": true }]);
                user.insert("emails".to_string(), emails);
            }
        }
        let mut meta = json!({
            "resourceType": "User",
            "location": format!("{base_url}/Users/{}", self.id),
        });
        let dates = match &self.record {
            Some(record) => Some((record.created_at, record.updated_at)),
            None => self
                .shows_account()
                .then_some((self.created_at, self.updated_at)),
        };
        if let Some((created, updated)) = dates {
            meta["created"] = json!(format_iso_millis(created));
            meta["lastModified"] = json!(format_iso_millis(updated));
        }
        user.insert("meta".to_string(), meta);
        Value::Object(user)
    }

    /// Whether the person meets one equality of a filter (`matchesUserFilter`).
    fn meets(&self, term: &ScimFilterTerm) -> bool {
        let Some(text) = term.text() else {
            return false;
        };
        match term.attribute.as_str() {
            "username" => {
                let record = self.record.as_ref();
                let user_name = record.and_then(|record| record.user_name.as_deref());
                let user_name = user_name.filter(|name| !name.is_empty());
                user_name.unwrap_or(&self.email).to_lowercase() == text.to_lowercase()
            }
            "id" => self.id.to_string() == text.to_lowercase(),
            // externalId is case-exact (RFC 7643, section 3.1).
            _ => {
                let record = self.record.as_ref();
                record.and_then(|record| record.external_id.as_deref()) == Some(text.as_str())
            }
        }
    }
}

/// One of the project's teams, as the group it is to the identity provider.
#[derive(Debug, Clone)]
pub(crate) struct ScimTeam {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    /// Whether people may rename it: not a team OneUptime keeps.
    is_editable: bool,
    is_deleteable: bool,
    /// Whether an identity provider holds it as a group (`scimGroupLinkedAt`).
    is_held: bool,
}

type TeamRow = (
    Uuid,
    Option<String>,
    DateTime<Utc>,
    DateTime<Utc>,
    Option<bool>,
    Option<bool>,
    bool,
);

const TEAM_SQL: &str = r#"
    SELECT _id, name, "createdAt", "updatedAt", "isTeamEditable", "isTeamDeleteable",
           "scimGroupLinkedAt" IS NOT NULL
      FROM "Team" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#;

impl ScimTeam {
    fn of(row: TeamRow) -> Self {
        let (id, name, created_at, updated_at, is_editable, is_deleteable, is_held) = row;
        Self {
            id,
            name: name.unwrap_or_default(),
            created_at,
            updated_at,
            is_editable: is_editable != Some(false),
            is_deleteable: is_deleteable != Some(false),
            is_held,
        }
    }

    /// Whether the team is the group `display_name` names (`isTeamOfPushedGroup`): spelled exactly
    /// so, or, while no identity provider holds it and it is a team people made, so that the two
    /// read as one name.
    fn is_group(&self, display_name: &str) -> bool {
        !display_name.is_empty()
            && (self.name == display_name
                || (is_same_scim_name(&self.name, display_name)
                    && !self.is_held
                    && self.is_editable))
    }
}

/// The teams that are the group `display_name` names, in the order a push takes them: the one
/// spelled exactly so first, then the oldest (`getTeamsOfPushedGroup`).
fn teams_of_group(teams: Vec<ScimTeam>, display_name: &str) -> Vec<ScimTeam> {
    let mut teams: Vec<ScimTeam> = teams
        .into_iter()
        .filter(|team| team.is_group(display_name))
        .collect();
    teams.sort_by_key(|team| team.name != display_name);
    teams
}

/// A table of the schema, or the failure to answer without it.
pub(crate) fn table(name: &str) -> Result<&'static PgTableDescriptor, ScimFailure> {
    find_table(name).ok_or_else(nothing_to_read)
}

/// What a read or write that finds nothing it must answers: a storage failure.
fn nothing_to_read() -> ScimFailure {
    db_fail(sqlx::Error::RowNotFound)
}

/// A write OneUptime refused, or one that failed, as SCIM answers it: a refusal in its own words,
/// and one for now with the status that says to ask again later.
pub(crate) fn write_fail(error: DbError) -> ScimFailure {
    let for_now = |status, detail| ScimFailure {
        status,
        scim_type: None,
        detail,
    };
    match error {
        DbError::BadData(why) | DbError::NotAuthorized(why) => ScimFailure::bad_request(&why),
        DbError::TooManyRequests(why)
        | DbError::TooManyRequestsWithRetryAfter { message: why, .. } => {
            for_now(StatusCode::TOO_MANY_REQUESTS, why)
        }
        DbError::ServiceUnavailable(why) => for_now(StatusCode::SERVICE_UNAVAILABLE, why),
        error => {
            tracing::error!(%error, "A SCIM request could not write its change.");
            db_fail(sqlx::Error::RowNotFound)
        }
    }
}

fn any_of(ids: &[Uuid]) -> Value {
    json!({ "_type": "Includes", "value": ids })
}

impl PgScimStore {
    // ------------------------------------------------------------------------------------------
    // People
    // ------------------------------------------------------------------------------------------

    async fn people(
        &self,
        conn: &PgScimConnection,
        lookup: Lookup<'_>,
    ) -> Result<Vec<ScimPerson>, ScimFailure> {
        let (condition, value) = match lookup {
            Lookup::Everybody => ("", String::new()),
            Lookup::Id(id) => (r#" AND u._id = $3::uuid"#, id.to_string()),
            Lookup::UserName(name) => (
                r#" AND lower(COALESCE(NULLIF(r."userName", ''), u.email)) = lower($3)"#,
                name.to_string(),
            ),
            Lookup::ExternalId(id) => (r#" AND r."externalId" = $3"#, id.to_string()),
        };
        let sql = format!("{PEOPLE_SQL}{condition}{PEOPLE_ORDER_SQL}");
        let rows: Vec<PersonRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(conn.config.id)
            .bind(conn.project_id)
            .bind(value)
            .fetch_all(self.pool())
            .await
            .map_err(db_fail)?;
        Ok(rows.into_iter().map(ScimPerson::of).collect())
    }

    /// The connection's people who meet every equality of `terms`, everybody when there are none
    /// (`listProjectScimUsers`).
    pub(crate) async fn list_project_users(
        &self,
        conn: &PgScimConnection,
        terms: &[ScimFilterTerm],
    ) -> Result<Vec<ScimPerson>, ScimFailure> {
        let first = terms.first();
        let text = first.and_then(ScimFilterTerm::text).unwrap_or_default();
        let lookup = match first.map(|term| term.attribute.as_str()) {
            None => Lookup::Everybody,
            Some("username") => Lookup::UserName(&text),
            Some("externalid") => Lookup::ExternalId(&text),
            Some(_) => match hyphenated_uuid(&text) {
                Some(id) => Lookup::Id(id),
                None => return Ok(Vec::new()),
            },
        };
        let mut people = self.people(conn, lookup).await?;
        people.retain(|person| terms.iter().all(|term| person.meets(term)));
        Ok(people)
    }

    /// The connection's person `user_id` names (`findProjectScimUser`).
    pub(crate) async fn get_project_user(
        &self,
        conn: &PgScimConnection,
        user_id: &str,
    ) -> Result<ScimPerson, ScimFailure> {
        let id = parse_uuid_or_not_found(user_id, PROJECT_USER_NOT_FOUND)?;
        let found = self.people(conn, Lookup::Id(id)).await?;
        let person = found.into_iter().next();
        person.ok_or_else(|| ScimFailure::not_found(PROJECT_USER_NOT_FOUND))
    }

    /// Creates the person a `POST` describes (`createProjectScimUser`): the account with their
    /// address, or the one that has it, in the connection's teams unless they are created
    /// inactive, and the connection's record of what was sent.
    ///
    /// Nothing the identity provider or the project reads of it says whether the address had an
    /// account before: the answer is the record, both are invited or both added, and an account's
    /// password is hashed either way, so that both take as long.
    pub(crate) async fn create_project_user(
        &self,
        conn: &PgScimConnection,
        body: &Value,
        license: &LicenseProvider,
    ) -> Result<ScimPerson, ScimFailure> {
        if !conn.auto_provision_users {
            return Err(ScimFailure::bad_request(PROJECT_AUTO_PROVISION_DISABLED));
        }
        let mut sent = merge_scim_user_attributes(&Map::new(), body, true);
        let described = Value::Object(sent.clone());
        let email = extract_scim_account_email(&described).ok_or_else(|| {
            ScimFailure::bad_request("A userName that is an email address is required, or an email address in emails: it is the address the person signs in to OneUptime with.")
        })?;
        let sent_name = described["userName"].as_str().map(str::trim);
        let user_name = sent_name.filter(|name| !name.is_empty()).unwrap_or(&email);
        let conflict = || {
            ScimFailure::conflict(&format!("A user with the userName \"{user_name}\" is already provisioned by this SCIM connection."))
        };
        let named = self.people(conn, Lookup::UserName(user_name)).await?;
        if named.iter().any(|person| person.record.is_some()) {
            return Err(conflict());
        }
        let account: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "User" WHERE lower(email) = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(&email)
        .fetch_optional(self.pool())
        .await
        .map_err(db_fail)?;
        let known = self
            .people(conn, Lookup::Id(account.unwrap_or_default()))
            .await?;
        if known.iter().any(|person| person.record.is_some()) {
            return Err(conflict());
        }
        if account.is_none() {
            // OneUptime Cloud makes no account that a sign-up would be refused.
            if self.is_billing_enabled() {
                let refusal = cloud_account_refusal(self.service(), &email).await;
                if let Some(refusal) = refusal.map_err(write_fail)? {
                    return Err(ScimFailure::bad_request(refusal));
                }
            }
            self.assert_enterprise_user_limit(license).await?;
        }
        let is_active = requested_user_active(body, true) != Some(false);
        if is_active {
            // Before an account is made: a project with no seat left leaves none behind.
            self.assert_project_seat_available(conn.project_id, account.unwrap_or_default())
                .await?;
        }

        let name = extract_scim_account_name(&described);
        let phone = extract_scim_phone_number(&described);
        let salt = PasswordHash::generate_salt();
        let password = Uuid::new_v4().to_string();
        let password = PasswordHash::hash(&password, &salt, self.encryption_secret())
            .map_err(password_hash_fail)?;
        let id = match account {
            Some(id) => id,
            None => {
                let id = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "User"
                       (_id, version, name, email, slug, password, "passwordSalt",
                        "isPasswordGenerated", "isEmailVerified", "companyPhoneNumber",
                        "isCompanyPhoneNumberAddedByAdmin", "createdByActorType")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, true, true, $7::text, $7 IS NOT NULL,
                               'System')"#,
                )
                .bind(id)
                .bind(cap_scim_name(name.as_deref(), 50))
                .bind(&email)
                .bind(slug_for("user", id))
                .bind(&password)
                .bind(&salt)
                .bind(phone.as_deref())
                .execute(self.pool())
                .await
                .map_err(db_fail)?;
                tell_of_new_account(self.service(), id).await;
                id
            }
        };
        self.give_profile(conn, id, name.as_deref(), phone.as_deref(), None)
            .await?;
        conn.note(format!("The person signs in to OneUptime with {email}."));
        if is_active {
            let teams = if conn.enable_push_groups || conn.default_team_ids.is_empty() {
                conn.note(format!("The connection puts nobody into a team itself, so the user waits in \"{UNASSIGNED_TEAM_NAME}\" until they are given one."));
                vec![self.ensure_unassigned_team(conn.project_id).await?]
            } else {
                conn.default_team_ids.clone()
            };
            self.add_to_teams(conn, &teams, id, name.as_deref()).await?;
        } else {
            conn.note(
                "The identity provider created the user as inactive, so they are added to no team.",
            );
        }
        sent.insert("userName".to_string(), json!(user_name));
        self.save_record(conn, id, is_active, &sent, &conflict)
            .await?;
        self.get_project_user(conn, &id.to_string()).await
    }

    /// Keeps what the identity provider sent of `user` (`ProjectSCIMUserService.saveRecord`).
    /// `conflict` is the answer when another of the connection's people has the name.
    async fn save_record(
        &self,
        conn: &PgScimConnection,
        user: Uuid,
        is_active: bool,
        sent: &Map<String, Value>,
        conflict: &(dyn Fn() -> ScimFailure + Sync),
    ) -> Result<(), ScimFailure> {
        let text = |key: &str| sent.get(key).and_then(Value::as_str).map(str::trim);
        let written = sqlx::query(
            r#"UPDATE "ProjectSCIMUser"
               SET "isActive" = $3, "userName" = $4, "externalId" = $5, "scimAttributes" = $6,
                   "updatedAt" = now(), version = version + 1
               WHERE "projectScimId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(conn.config.id)
        .bind(user)
        .bind(is_active)
        .bind(text("userName"))
        .bind(text("externalId"))
        .bind(Value::Object(sent.clone()))
        .execute(self.pool())
        .await
        .map_err(|error| unique_or_failed(error, conflict))?;
        if written.rows_affected() > 0 {
            return Ok(());
        }
        sqlx::query(
            r#"INSERT INTO "ProjectSCIMUser"
               (_id, version, "projectId", "projectScimId", "userId",
                "isActive", "userName", "externalId", "scimAttributes", "createdByActorType")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'System')"#,
        )
        .bind(Uuid::new_v4())
        .bind(conn.project_id)
        .bind(conn.config.id)
        .bind(user)
        .bind(is_active)
        .bind(text("userName"))
        .bind(text("externalId"))
        .bind(Value::Object(sent.clone()))
        .execute(self.pool())
        .await
        .map_err(|error| unique_or_failed(error, conflict))?;
        Ok(())
    }

    /// Gives the account the identity provider's name and phone number where this project manages
    /// it ([`PgScimStore::may_change_user_name`]); any other account keeps its own. Nobody is told
    /// which: it would say whether the account belongs to other projects.
    ///
    /// A number that is new is marked as added by an administrator. When the identity provider
    /// takes back the one it gave, `former_phone`, and gives no other, it goes from the account
    /// too; a number the person entered themselves stays.
    async fn give_profile(
        &self,
        conn: &PgScimConnection,
        user: Uuid,
        name: Option<&str>,
        phone: Option<&str>,
        former_phone: Option<&str>,
    ) -> Result<(), ScimFailure> {
        let may_change = self.may_change_user_name(conn.project_id, user).await;
        if !may_change.map_err(db_fail)? {
            return Ok(());
        }
        sqlx::query(
            r#"UPDATE "User" account
               SET name = COALESCE($2, account.name), "companyPhoneNumber" = next.phone,
                   "isCompanyPhoneNumberAddedByAdmin" =
                       CASE WHEN next.phone IS NOT DISTINCT FROM account."companyPhoneNumber"
                            THEN account."isCompanyPhoneNumberAddedByAdmin"
                            ELSE next.phone IS NOT NULL END,
                   "updatedAt" = now()
               FROM (
                   SELECT COALESCE($3, NULLIF("companyPhoneNumber",
                              CASE WHEN "isCompanyPhoneNumberAddedByAdmin" THEN $4 END)) AS phone
                     FROM "User" WHERE _id = $1
               ) next
               WHERE account._id = $1"#,
        )
        .bind(user)
        .bind(cap_scim_name(name, 50))
        .bind(phone)
        .bind(former_phone)
        .execute(self.pool())
        .await
        .map_err(db_fail)?;
        Ok(())
    }

    /// Applies a `PUT` (the whole person) or a `PATCH` (`updateProjectScimUser`): the record takes
    /// what the identity provider sent, the account as much of it as this project may give it, and
    /// a deactivation takes the person out of the connection's teams.
    ///
    /// Below the plan SCIM needs, a deactivation goes through and changes nothing else, and so
    /// does an update that asks for nothing new; one that would let the person back into a team,
    /// or give them another address or name, is refused before anything is written.
    pub(crate) async fn update_project_user(
        &self,
        conn: &PgScimConnection,
        user_id: &str,
        body: &Value,
        is_put: bool,
    ) -> Result<ScimPerson, ScimFailure> {
        let person = self.get_project_user(conn, user_id).await?;
        let current = person.attributes();
        let before = Value::Object(current.clone());
        let mut next = merge_scim_user_attributes(&current, body, is_put);
        // The number the identity provider gave before, for when it takes it back. One it only does
        // not mention any more stays with the account.
        let former_phone = (person.record.is_some() && next.contains_key("phoneNumbers"))
            .then(|| extract_scim_phone_number(&before))
            .flatten();
        let asked_active = requested_user_active(body, is_put);
        let is_active = asked_active.unwrap_or(person.is_active());
        let manages_teams = !conn.enable_push_groups;
        let deactivates = asked_active == Some(false);

        if conn.config.below_plan {
            let gives_access = asked_active == Some(true)
                && manages_teams
                && self.lacks_one_of(conn, person.id).await?;
            let takes_access = deactivates && conn.auto_deprovision_users;
            let renames = addresses(&next) != addresses(&current)
                || extract_scim_account_name(&Value::Object(next.clone()))
                    != extract_scim_account_name(&before);
            if gives_access || (renames && !takes_access) {
                return Err(ScimFailure::below_plan(&conn.config.stopped_message()));
            }
            next = current;
            conn.note(BELOW_PLAN_STEP);
        } else {
            let was_switched = is_active != person.is_active();
            conn.note(changes_step(&current, &next, was_switched));
        }

        if deactivates && !conn.auto_deprovision_users {
            conn.note(REMOVES_NOBODY_STEP);
        } else if deactivates {
            let mut teams = if manages_teams {
                conn.default_team_ids.clone()
            } else {
                conn.note(GROUPS_DECIDE_STEP);
                Vec::new()
            };
            teams.extend(self.unassigned_team(conn.project_id).await?);
            self.take_out_of_teams(conn, person.id, &teams).await?;
        }
        let sent = Value::Object(next.clone());
        let name = extract_scim_account_name(&sent);
        if asked_active == Some(true) && manages_teams && !conn.config.below_plan {
            self.add_to_teams(conn, &conn.default_team_ids, person.id, name.as_deref())
                .await?;
        }
        if !conn.config.below_plan {
            let phone = extract_scim_phone_number(&sent);
            self.give_profile(
                conn,
                person.id,
                name.as_deref(),
                phone.as_deref(),
                former_phone.as_deref(),
            )
            .await?;
            let address = extract_scim_account_email(&sent);
            if let Some(address) = &address {
                self.give_address(conn, &person, address).await?;
            }
            self.rename_invitations(conn, person.id, name.as_deref())
                .await?;
            // Said of everybody alike: whose account took it, and whose did not, tells which
            // accounts other projects use.
            if address.is_some() && address != extract_scim_account_email(&before) {
                conn.note(address_step(self.is_billing_enabled()));
            }
            if name.is_some() && name != extract_scim_account_name(&before) {
                conn.note(profile_step("name"));
            }
            if phone.is_some() && phone != extract_scim_phone_number(&before) {
                conn.note(profile_step("phone number"));
            }
        }
        let taken =
            || ScimFailure::conflict("Another user of this SCIM connection has the userName.");
        self.save_record(conn, person.id, is_active, &next, &taken)
            .await?;
        self.get_project_user(conn, &person.id.to_string()).await
    }

    /// Whether the person is missing from one of the connection's teams: whether an `active: true`
    /// would let them back in (`wouldActivationAddToTeams`).
    async fn lacks_one_of(&self, conn: &PgScimConnection, user: Uuid) -> Result<bool, ScimFailure> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM unnest($3::uuid[]) team(id)
                   WHERE NOT EXISTS (
                       SELECT 1 FROM "TeamMember" m
                       WHERE m."projectId" = $1 AND m."userId" = $2 AND m."teamId" = team.id
                         AND m."deletedAt" IS NULL))"#,
        )
        .bind(conn.project_id)
        .bind(user)
        .bind(&conn.default_team_ids)
        .fetch_one(self.pool())
        .await
        .map_err(db_fail)
    }

    /// Gives the account `address` to sign in with, where this project's SCIM may: never on the
    /// hosted service, only to an account this project manages, and only an address no other
    /// account has. The record keeps it either way, and nobody is told.
    async fn give_address(
        &self,
        conn: &PgScimConnection,
        person: &ScimPerson,
        address: &str,
    ) -> Result<(), ScimFailure> {
        if self.is_billing_enabled() || address.eq_ignore_ascii_case(&person.email) {
            return Ok(());
        }
        let may_change = self.may_change_user_name(conn.project_id, person.id).await;
        if !may_change.map_err(db_fail)? {
            return Ok(());
        }
        if self.is_anothers_address(address, person.id).await? {
            return Ok(());
        }
        let update = scim_email_update_by(person.id, address);
        let Err(refusal) = self.service().update_by(table("User")?, update).await else {
            return Ok(());
        };
        // Another account may have taken it since. It is that account's then, as one it had before.
        if self.is_anothers_address(address, person.id).await? {
            return Ok(());
        }
        Err(write_fail(refusal))
    }

    /// Whether another account has `address`. One that was deleted keeps its own for as long as
    /// its row is there.
    async fn is_anothers_address(&self, address: &str, user: Uuid) -> Result<bool, ScimFailure> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "User" WHERE lower(email) = $1 AND _id <> $2)"#,
        )
        .bind(address)
        .bind(user)
        .fetch_one(self.pool())
        .await
        .map_err(db_fail)
    }

    /// The person's invitations into the project that still wait take the identity provider's new
    /// name for them: the project goes on seeing it until they accept.
    async fn rename_invitations(
        &self,
        conn: &PgScimConnection,
        user: Uuid,
        name: Option<&str>,
    ) -> Result<(), ScimFailure> {
        let renamed: Vec<Uuid> = sqlx::query_scalar(
            r#"UPDATE "TeamMember" SET "inviteeName" = $3, "updatedAt" = now()
               WHERE "projectId" = $1 AND "userId" = $2 AND "hasAcceptedInvitation" = false
                 AND "deletedAt" IS NULL AND $3::text IS NOT NULL
                 AND "inviteeName" IS DISTINCT FROM $3
               RETURNING _id"#,
        )
        .bind(conn.project_id)
        .bind(user)
        .bind(cap_scim_name(name, 100))
        .fetch_all(self.pool())
        .await
        .map_err(db_fail)?;
        (self.service())
            .announce_update("TeamMember", &renamed, &["inviteeName"])
            .await;
        Ok(())
    }

    /// Deletes a person (`deleteProjectScimUser`): out of the teams the connection put them in -
    /// its default teams, and "Unassigned"; with Push Groups, the teams its groups manage are the
    /// identity provider's to change - and the connection's record of them gone. Their account
    /// stays.
    pub(crate) async fn delete_project_user(
        &self,
        conn: &PgScimConnection,
        user_id: &str,
    ) -> Result<ScimPerson, ScimFailure> {
        let person = self.get_project_user(conn, user_id).await?;
        if !conn.auto_deprovision_users {
            return Err(ScimFailure::bad_request(PROJECT_AUTO_DEPROVISION_DISABLED));
        }
        let mut teams = if conn.enable_push_groups {
            conn.note(GROUPS_DECIDE_STEP);
            Vec::new()
        } else {
            conn.default_team_ids.clone()
        };
        teams.extend(self.unassigned_team(conn.project_id).await?);
        self.take_out_of_teams(conn, person.id, &teams).await?;
        sqlx::query(
            r#"DELETE FROM "ProjectSCIMUser" WHERE "projectScimId" = $1 AND "userId" = $2"#,
        )
        .bind(conn.config.id)
        .bind(person.id)
        .execute(self.pool())
        .await
        .map_err(db_fail)?;
        conn.note(
            "The connection has no record of the user any more. Their OneUptime account stays.",
        );
        Ok(person)
    }

    // ------------------------------------------------------------------------------------------
    // Memberships (`ProjectSCIMAccountPolicy.addUserToTeam`, `TeamMemberService`)
    // ------------------------------------------------------------------------------------------

    /// Adds `user` to `teams` ([`Self::add_to_team`]), and notes which of them they are new to:
    /// not whether as a member or as somebody invited.
    async fn add_to_teams(
        &self,
        conn: &PgScimConnection,
        teams: &[Uuid],
        user: Uuid,
        name: Option<&str>,
    ) -> Result<(), ScimFailure> {
        for (team, called) in self.names_of(teams).await? {
            let is_added = self.add_to_team(conn.project_id, team, user, name).await?;
            conn.note(if is_added {
                format!("Added the user to the team \"{called}\".")
            } else {
                format!("The user is in the team \"{called}\" already.")
            });
        }
        Ok(())
    }

    /// Takes `user` out of `teams`, and notes which of them they were in.
    async fn take_out_of_teams(
        &self,
        conn: &PgScimConnection,
        user: Uuid,
        teams: &[Uuid],
    ) -> Result<(), ScimFailure> {
        let of_user = self.team_ids_of(conn.project_id, user).await?;
        let mut left = self.names_of(teams).await?;
        left.retain(|(team, _)| of_user.contains(team));
        self.remove_from_teams(conn.project_id, &[user], teams)
            .await?;
        if left.is_empty() {
            conn.note("There was no team to take the user out of.");
        }
        for (_, called) in left {
            conn.note(format!("Took the user out of the team \"{called}\"."));
        }
        Ok(())
    }

    /// `teams` with their names, but for those that are deleted.
    async fn names_of(&self, teams: &[Uuid]) -> Result<Vec<(Uuid, String)>, ScimFailure> {
        sqlx::query_as(
            r#"SELECT _id, COALESCE(name, '') FROM "Team"
               WHERE _id = ANY($1) AND "deletedAt" IS NULL ORDER BY name, _id"#,
        )
        .bind(teams)
        .fetch_all(self.pool())
        .await
        .map_err(db_fail)
    }

    /// Adds `user` to `team`, unless they are in it: as a member on a self-hosted install, and on
    /// the hosted service only where they have joined the project already - everybody else is
    /// invited, and accepts for themselves. `name` is what the identity provider calls them, which
    /// the project sees until they accept. Whether a membership was made.
    async fn add_to_team(
        &self,
        project: Uuid,
        team: Uuid,
        user: Uuid,
        name: Option<&str>,
    ) -> Result<bool, ScimFailure> {
        let (is_in_team, has_joined, is_in_project): (bool, bool, bool) = sqlx::query_as(
            r#"SELECT COALESCE(bool_or("teamId" = $3), false),
                      COALESCE(bool_or("hasAcceptedInvitation"), false), COUNT(*) > 0
                 FROM "TeamMember"
                WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .bind(user)
        .bind(team)
        .fetch_one(self.pool())
        .await
        .map_err(db_fail)?;
        if is_in_team {
            return Ok(false);
        }
        self.assert_project_seat_available(project, user).await?;
        let mut membership = Map::from_iter([
            ("projectId".to_string(), json!(project)),
            ("teamId".to_string(), json!(team)),
            ("userId".to_string(), json!(user)),
            (
                "hasAcceptedInvitation".to_string(),
                json!(!self.is_billing_enabled() || has_joined),
            ),
        ]);
        if let Some(name) = cap_scim_name(name, 100) {
            membership.insert("inviteeName".to_string(), json!(name));
        }
        let mut create = ou_db_pg::CreateBy::new(membership, InteractionProps::root());
        // One email with their first invitation into the project: a group sync must not mail them
        // every time it runs.
        create.misc_data_props.insert(
            ou_domain_core::hooks::SEND_INVITATION_EMAIL_KEY.to_string(),
            json!(!is_in_project),
        );
        self.service()
            .create_with(table("TeamMember")?, create)
            .await
            .map_err(write_fail)?;
        Ok(true)
    }

    /// Takes `users` out of `teams`, and answers how many memberships that ended. A team that must
    /// keep a member keeps its last one: the whole request is refused, and says so.
    async fn remove_from_teams(
        &self,
        project: Uuid,
        users: &[Uuid],
        teams: &[Uuid],
    ) -> Result<u64, ScimFailure> {
        if users.is_empty() || teams.is_empty() {
            return Ok(0);
        }
        let memberships = Map::from_iter([
            ("projectId".to_string(), json!(project)),
            ("userId".to_string(), any_of(users)),
            ("teamId".to_string(), any_of(teams)),
        ]);
        let delete = DeleteBy::new(memberships, InteractionProps::root());
        self.service()
            .delete_by(table("TeamMember")?, delete)
            .await
            .map_err(write_fail)
    }

    /// The project's "Unassigned" team, where people SCIM creates wait for a group.
    async fn unassigned_team(&self, project: Uuid) -> Result<Option<Uuid>, ScimFailure> {
        sqlx::query_scalar(
            r#"SELECT _id FROM "Team"
               WHERE "projectId" = $1 AND name = $2 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(project)
        .bind(UNASSIGNED_TEAM_NAME)
        .fetch_optional(self.pool())
        .await
        .map_err(db_fail)
    }

    async fn ensure_unassigned_team(&self, project: Uuid) -> Result<Uuid, ScimFailure> {
        if let Some(id) = self.unassigned_team(project).await? {
            return Ok(id);
        }
        self.create("Team", json!({
            "projectId": project,
            "name": UNASSIGNED_TEAM_NAME,
            "description": "Users provisioned via SCIM without a group assignment are placed in this team. This team has no permissions.",
            "isPermissionsEditable": false,
            "isTeamDeleteable": false,
            "isTeamEditable": false,
            "shouldHaveAtLeastOneMember": false,
        }))
        .await
    }

    /// Makes a row of the table `kind` with every hook of its own, and answers its id.
    pub(crate) async fn create(&self, kind: &str, row: Value) -> Result<Uuid, ScimFailure> {
        let row = row.as_object().cloned().unwrap_or_default();
        let root = InteractionProps::root();
        let created = self
            .service()
            .create(table(kind)?, row, &root, Vec::new())
            .await
            .map_err(write_fail)?;
        let id = created.record.get("_id").and_then(Value::as_str);
        let id = id.and_then(|id| Uuid::parse_str(id).ok());
        id.ok_or_else(nothing_to_read)
    }

    // ------------------------------------------------------------------------------------------
    // Groups
    // ------------------------------------------------------------------------------------------

    async fn teams(&self, project: Uuid) -> Result<Vec<ScimTeam>, ScimFailure> {
        let sql = format!(r#"{TEAM_SQL} ORDER BY "createdAt", _id"#);
        let rows: Vec<TeamRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(project)
            .fetch_all(self.pool())
            .await
            .map_err(db_fail)?;
        Ok(rows.into_iter().map(ScimTeam::of).collect())
    }

    /// The project's teams that meet every equality of `terms`, all of them when there are none,
    /// oldest first (`listProjectScimGroups`). A `displayName` answers the teams a push of that
    /// name would take, the one it takes first in front: an identity provider looks a group up
    /// before it pushes it, and keeps the id it finds. `members` answers the groups a person is in.
    pub(crate) async fn list_project_groups(
        &self,
        conn: &PgScimConnection,
        terms: &[ScimFilterTerm],
    ) -> Result<Vec<ScimTeam>, ScimFailure> {
        let mut teams = self.teams(conn.project_id).await?;
        for term in terms {
            let Some(text) = term.text() else {
                return Ok(Vec::new());
            };
            match term.attribute.as_str() {
                "displayname" => teams = teams_of_group(teams, &text),
                "id" => teams.retain(|team| team.id.to_string() == text.to_lowercase()),
                _ => {
                    let of_person = match hyphenated_uuid(&text) {
                        Some(user) => self.team_ids_of(conn.project_id, user).await?,
                        None => BTreeSet::new(),
                    };
                    teams.retain(|team| of_person.contains(&team.id));
                }
            }
        }
        Ok(teams)
    }

    async fn team_ids_of(&self, project: Uuid, user: Uuid) -> Result<BTreeSet<Uuid>, ScimFailure> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "teamId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = $2 AND "teamId" IS NOT NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .bind(user)
        .fetch_all(self.pool())
        .await
        .map_err(db_fail)?;
        Ok(ids.into_iter().collect())
    }

    /// The project's team `group_id` names. A group the identity provider reads or changes by its
    /// id is one it holds, which is noted - not below the plan SCIM needs, where nothing is.
    pub(crate) async fn get_project_group(
        &self,
        conn: &PgScimConnection,
        group_id: &str,
    ) -> Result<ScimTeam, ScimFailure> {
        let id = parse_uuid_or_not_found(group_id, PROJECT_GROUP_NOT_FOUND)?;
        let sql = format!("{TEAM_SQL} AND _id = $2");
        let row: Option<TeamRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(conn.project_id)
            .bind(id)
            .fetch_optional(self.pool())
            .await
            .map_err(db_fail)?;
        let team = row.map(ScimTeam::of);
        let team = team.ok_or_else(|| ScimFailure::not_found(PROJECT_GROUP_NOT_FOUND))?;
        if !conn.config.below_plan {
            self.mark_held(&team).await?;
        }
        Ok(team)
    }

    /// Notes that an identity provider holds `team` as a group (`markHeldByProvider`). Written
    /// without the team's hooks: the teams OneUptime keeps, which no update changes, are held too.
    async fn mark_held(&self, team: &ScimTeam) -> Result<(), ScimFailure> {
        if !team.is_held {
            let held_since = [("scimGroupLinkedAt", json!(Utc::now()))];
            (self.service())
                .write_columns("Team", team.id, held_since)
                .await
                .map_err(write_fail)?;
        }
        Ok(())
    }

    /// Renames `team` as the identity provider names it. One OneUptime keeps has its own name.
    async fn rename_team(
        &self,
        conn: &PgScimConnection,
        team: &ScimTeam,
        name: &str,
    ) -> Result<(), ScimFailure> {
        if name.is_empty() || name == team.name {
            return Ok(());
        }
        if !team.is_editable {
            return Err(ScimFailure::bad_request(&team_kept_message(&team.name)));
        }
        let change = Map::from_iter([("name".to_string(), json!(name))]);
        self.service()
            .update_one_by_id(
                table("Team")?,
                team.id,
                change,
                None,
                &InteractionProps::root(),
            )
            .await
            .map_err(write_fail)?;
        conn.note(format!("Renamed the team \"{}\" to \"{name}\".", team.name));
        Ok(())
    }

    async fn member_ids(&self, project: Uuid, team: Uuid) -> Result<BTreeSet<Uuid>, ScimFailure> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "teamId" = $2 AND "userId" IS NOT NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .bind(team)
        .fetch_all(self.pool())
        .await
        .map_err(db_fail)?;
        Ok(ids.into_iter().collect())
    }

    /// Adds the people `members` names to `team`, and takes whoever it added out of "Unassigned"
    /// (`addGroupMembersToTeam`). An id that is not one of the connection's people adds nobody:
    /// a group may not reach an account the project does not have.
    async fn add_group_members(
        &self,
        conn: &PgScimConnection,
        team: Uuid,
        members: &[String],
    ) -> Result<(), ScimFailure> {
        let mut added = Vec::new();
        let mut known = 0;
        for member in members {
            let Some(id) = hyphenated_uuid(member.trim()) else {
                continue;
            };
            let found = self.people(conn, Lookup::Id(id)).await?;
            let Some(person) = found.into_iter().next() else {
                continue;
            };
            known += 1;
            let record = person.record.as_ref().map(|_| person.attributes());
            let name = record.and_then(|sent| extract_scim_account_name(&Value::Object(sent)));
            let is_added = self
                .add_to_team(conn.project_id, team, id, name.as_deref())
                .await?;
            added.extend(is_added.then_some(id));
        }
        if !members.is_empty() {
            conn.note(format!(
                "Members to add: {}. Added: {}, in the team already: {}, left out because the connection has no such user: {}.",
                members.len(),
                added.len(),
                known - added.len(),
                members.len() - known
            ));
        }
        self.leave_unassigned(conn, team, &added).await
    }

    /// Takes `users`, who are in `team` now, out of "Unassigned" - unless that is the team.
    async fn leave_unassigned(
        &self,
        conn: &PgScimConnection,
        team: Uuid,
        users: &[Uuid],
    ) -> Result<(), ScimFailure> {
        let unassigned = self.unassigned_team(conn.project_id).await?;
        let unassigned: Vec<Uuid> = unassigned.into_iter().filter(|id| *id != team).collect();
        let left = self
            .remove_from_teams(conn.project_id, users, &unassigned)
            .await?;
        if left > 0 {
            conn.note(format!(
                "Members who do not wait in \"{UNASSIGNED_TEAM_NAME}\" any more: {left}."
            ));
        }
        Ok(())
    }

    /// Makes the people `members` names the team's, writing only the difference
    /// (`replaceGroupMembersOfTeam`): whoever stays keeps their membership, and with it their
    /// on-call duties and settings. Below the plan SCIM needs, only the removals are written.
    async fn replace_group_members(
        &self,
        conn: &PgScimConnection,
        team: Uuid,
        members: &[String],
    ) -> Result<(), ScimFailure> {
        let listed: BTreeSet<String> = members.iter().map(|id| comparable_user_id(id)).collect();
        let current = self.member_ids(conn.project_id, team).await?;
        let (kept, left_out): (Vec<Uuid>, Vec<Uuid>) = current
            .into_iter()
            .partition(|id| listed.contains(&id.to_string()));
        let left = self
            .remove_from_teams(conn.project_id, &left_out, &[team])
            .await?;
        conn.note(format!(
            "Members who stay in the team: {}, taken out of it: {left}.",
            kept.len()
        ));
        if !conn.config.below_plan {
            self.add_group_members(conn, team, members).await?;
        }
        self.leave_unassigned(conn, team, &kept).await
    }

    /// Creates the group a `POST` describes, or takes the team whose name reads as the group's
    /// instead of making a twin, and adds the members it lists (`takeTeamForPushedGroup`). Whether
    /// a team was made.
    pub(crate) async fn create_project_group(
        &self,
        conn: &PgScimConnection,
        body: &Value,
    ) -> Result<(ScimTeam, bool), ScimFailure> {
        let name = body["displayName"].as_str().map(str::trim);
        let name = name
            .filter(|name| !name.is_empty())
            .ok_or_else(|| ScimFailure::bad_request("displayName is required"))?;
        let members = listed_member_ids(body.get("members"))?;
        let teams = self.teams(conn.project_id).await?;
        let taken = teams_of_group(teams, name).into_iter().next();
        let is_made = taken.is_none();
        let id = match taken {
            Some(team) => {
                conn.note(format!(
                    "The team \"{}\" has the group's name, so it is the group from now on.",
                    team.name
                ));
                self.rename_team(conn, &team, name).await?;
                team.id
            }
            None => {
                let team = json!({
                    "projectId": conn.project_id,
                    "name": name,
                    "isTeamEditable": true,
                    "isTeamDeleteable": true,
                    "shouldHaveAtLeastOneMember": false,
                });
                let id = self.create("Team", team).await?;
                conn.note(format!("Made the team \"{name}\"."));
                id
            }
        };
        // Read by its id, so noted as held by the identity provider.
        let team = self.get_project_group(conn, &id.to_string()).await?;
        self.add_group_members(conn, team.id, &members).await?;
        Ok((team, is_made))
    }

    /// Applies a group `PATCH`, in order (`applyGroupPatchActions`).
    pub(crate) async fn patch_project_group(
        &self,
        conn: &PgScimConnection,
        group_id: &str,
        operations: Option<&Value>,
    ) -> Result<ScimTeam, ScimFailure> {
        let team = self.get_project_group(conn, group_id).await?;
        let mut actions = plan_scim_group_patch(operations);
        if conn.config.below_plan {
            let members = self.member_ids(conn.project_id, team.id).await?;
            let members = members.iter().map(Uuid::to_string).collect();
            let (verdict, allowed) = scim_group_patch_below_plan(&actions, &team.name, &members);
            if verdict == ScimUpdateBelowPlan::Refused {
                return Err(ScimFailure::below_plan(&conn.config.stopped_message()));
            }
            actions = allowed;
            conn.note(BELOW_PLAN_STEP);
        }
        if actions.is_empty() {
            conn.note("Nothing in the request changes the group's name or its members.");
        }
        for action in &actions {
            match action {
                ScimGroupPatchAction::RemoveMembers(ids) => {
                    let ids: Vec<Uuid> = ids.iter().filter_map(|id| hyphenated_uuid(id)).collect();
                    let left = self
                        .remove_from_teams(conn.project_id, &ids, &[team.id])
                        .await?;
                    conn.note(format!("Members taken out of the team: {left}."));
                }
                ScimGroupPatchAction::AddMembers(ids) if !conn.config.below_plan => {
                    self.add_group_members(conn, team.id, ids).await?;
                }
                ScimGroupPatchAction::ReplaceMembers(ids) => {
                    self.replace_group_members(conn, team.id, ids).await?;
                }
                ScimGroupPatchAction::Rename(name) => self.rename_team(conn, &team, name).await?,
                _ => {}
            }
        }
        self.get_project_group(conn, group_id).await
    }

    /// Replaces a group's name and members (`PUT`). Below the plan SCIM needs, one that lists
    /// nobody new takes access away, so it goes through, and the group keeps its name.
    pub(crate) async fn replace_project_group(
        &self,
        conn: &PgScimConnection,
        group_id: &str,
        body: &Value,
    ) -> Result<ScimTeam, ScimFailure> {
        let team = self.get_project_group(conn, group_id).await?;
        let members = listed_member_ids(body.get("members"))?;
        let name = body["displayName"].as_str().unwrap_or_default();
        if conn.config.below_plan {
            let current = self.member_ids(conn.project_id, team.id).await?;
            let current = current.iter().map(Uuid::to_string).collect();
            let replace = [
                ScimGroupPatchAction::ReplaceMembers(members.clone()),
                ScimGroupPatchAction::Rename(if name.is_empty() {
                    team.name.clone()
                } else {
                    name.to_string()
                }),
            ];
            let (verdict, _) = scim_group_patch_below_plan(&replace, &team.name, &current);
            if verdict == ScimUpdateBelowPlan::Refused {
                return Err(ScimFailure::below_plan(&conn.config.stopped_message()));
            }
            conn.note(BELOW_PLAN_STEP);
        } else {
            self.rename_team(conn, &team, name).await?;
        }
        self.replace_group_members(conn, team.id, &members).await?;
        self.get_project_group(conn, group_id).await
    }

    /// Deletes a group: its members out of it, and then the team. One OneUptime keeps stays.
    pub(crate) async fn delete_project_group(
        &self,
        conn: &PgScimConnection,
        group_id: &str,
    ) -> Result<ScimTeam, ScimFailure> {
        let team = self.get_project_group(conn, group_id).await?;
        if !team.is_deleteable {
            return Err(ScimFailure::bad_request(GROUP_KEPT_MESSAGE));
        }
        let members: Vec<Uuid> = self
            .member_ids(conn.project_id, team.id)
            .await?
            .into_iter()
            .collect();
        let left = self
            .remove_from_teams(conn.project_id, &members, &[team.id])
            .await?;
        let delete = DeleteBy::by_id(team.id, InteractionProps::root());
        self.service()
            .delete_by(table("Team")?, delete)
            .await
            .map_err(write_fail)?;
        conn.note(format!(
            "Took all members ({left}) out of the team \"{}\", and deleted it.",
            team.name
        ));
        Ok(team)
    }

    /// The groups to answer with (`formatTeamForSCIM`), with their members unless the request
    /// leaves them out. A member is shown by the address the identity provider gave them, or the
    /// account's where it has not written them - never by the account's name.
    pub(crate) async fn render_groups(
        &self,
        conn: &PgScimConnection,
        base_url: &str,
        teams: &[ScimTeam],
        shows_members: bool,
    ) -> Result<Vec<Value>, ScimFailure> {
        let mut members: BTreeMap<Uuid, Vec<Value>> = BTreeMap::new();
        if shows_members && !teams.is_empty() {
            let ids: Vec<Uuid> = teams.iter().map(|team| team.id).collect();
            let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
                r#"SELECT DISTINCT "teamId", "userId" FROM "TeamMember"
                   WHERE "projectId" = $1 AND "teamId" = ANY($2) AND "userId" IS NOT NULL
                     AND "deletedAt" IS NULL
                   ORDER BY 1, 2"#,
            )
            .bind(conn.project_id)
            .bind(&ids)
            .fetch_all(self.pool())
            .await
            .map_err(db_fail)?;
            let people = self.people(conn, Lookup::Everybody).await?;
            let addresses: BTreeMap<Uuid, String> = people
                .iter()
                .map(|person| (person.id, person.address()))
                .collect();
            for (team, user) in rows {
                if let Some(address) = addresses.get(&user) {
                    members.entry(team).or_default().push(json!({
                        "value": user,
                        "display": address,
                        "$ref": format!("{base_url}/Users/{user}"),
                    }));
                }
            }
        }
        Ok(teams
            .iter()
            .map(|team| {
                let mut group = json!({
                    "schemas": [SCIM_GROUP_SCHEMA],
                    "id": team.id,
                    "displayName": team.name,
                    "meta": {
                        "resourceType": "Group",
                        "created": format_iso_millis(team.created_at),
                        "lastModified": format_iso_millis(team.updated_at),
                        "location": format!("{base_url}/Groups/{}", team.id),
                    },
                });
                if shows_members {
                    group["members"] = json!(members.remove(&team.id).unwrap_or_default());
                }
                group
            })
            .collect())
    }
}

/// The addresses the identity provider gives a person - their `userName` and `emails` - each once,
/// as they compare.
fn addresses(attributes: &Map<String, Value>) -> BTreeSet<String> {
    let emails = attributes.get("emails").and_then(Value::as_array);
    let emails = emails.into_iter().flatten().map(|email| &email["value"]);
    attributes
        .get("userName")
        .into_iter()
        .chain(emails)
        .filter_map(Value::as_str)
        .map(|address| address.trim().to_lowercase())
        .filter(|address| !address.is_empty())
        .collect()
}

/// A write another of the connection's people is in the way of, or one that failed.
fn unique_or_failed(
    error: sqlx::Error,
    conflict: &(dyn Fn() -> ScimFailure + Sync),
) -> ScimFailure {
    let is_taken = error
        .as_database_error()
        .is_some_and(|error| error.is_unique_violation());
    if is_taken {
        conflict()
    } else {
        db_fail(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_the_schema_does_not_have_is_a_storage_failure() {
        let failure = table("NoSuchTable").err();
        assert_eq!(
            failure.map(|failure| failure.status),
            Some(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
        );
    }
}
