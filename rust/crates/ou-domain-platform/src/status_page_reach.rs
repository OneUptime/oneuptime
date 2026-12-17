//! Whether an announcement, a maintenance event, a maintenance template or a maintenance
//! event's public note shows on a status page, and whether it tells its subscribers - or why
//! not: `POST /<record>/reach` (`PickedStatusPagesReachBuilder`) and
//! `POST /scheduled-maintenance/public-note-reach` (`ScheduledMaintenancePublicNoteReach`).
//!
//! The answer is one reason, or none, and names no page. Who may ask is who may write the
//! record: its permissions, the project's own pages, and the pages the caller may read.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::{find_table, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::dashboards_integrations::dashboard_pg_service;
use crate::pg_store::id_of;
use crate::state::PlatformDomainState;
use crate::status_pages_forms::insert_no_cache_headers;
use crate::{assert_authenticated_project_principal, PlatformError, RequestHeaders};

/// How many status pages one request may name (`maxStatusPagesPerRequest`).
const MAX_STATUS_PAGES: usize = 1000;

/// What an answer is when no status page shows the record.
const NO_STATUS_PAGES: &str = "NoStatusPages";

/// A kind of record whose form picks the status pages it shows on
/// (`PickedStatusPagesRecordKind`).
struct PickedPagesRecord {
    table: &'static str,
    /// The body's key for the record an Edit edits.
    id_key: &'static str,
    /// What a refusal calls the record, in a sentence.
    name: &'static str,
    /// The status page column that says whether a page shows this kind of record.
    shown_while: &'static str,
}

const ANNOUNCEMENT: PickedPagesRecord = PickedPagesRecord {
    table: "StatusPageAnnouncement",
    id_key: "announcementId",
    name: "announcement",
    shown_while: "showAnnouncementsOnStatusPage",
};

const MAINTENANCE_EVENT: PickedPagesRecord = PickedPagesRecord {
    table: "ScheduledMaintenance",
    id_key: "scheduledMaintenanceId",
    name: "maintenance event",
    shown_while: SHOWS_MAINTENANCE,
};

const MAINTENANCE_TEMPLATE: PickedPagesRecord = PickedPagesRecord {
    table: "ScheduledMaintenanceTemplate",
    id_key: "scheduledMaintenanceTemplateId",
    name: "maintenance template",
    shown_while: SHOWS_MAINTENANCE,
};

const SHOWS_MAINTENANCE: &str = "showScheduledMaintenanceEventsOnStatusPage";

/// `POST /status-page-announcement/reach`. On an Edit it says where the announcement's own
/// notification stands too.
pub(crate) async fn announcement(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    let asked = Asked::new(&state, &headers)?;
    let (pages, record) = read_request(&body, &ANNOUNCEMENT)?;
    let mut answer = asked.picked_pages(&ANNOUNCEMENT, &pages, record).await?;
    if let Some(id) = record {
        let status: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "subscriberNotificationStatus" FROM "StatusPageAnnouncement"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(asked.project)
        .fetch_optional(asked.pool)
        .await
        .map_err(read_failed)?;
        answer.insert(
            "originalNotificationStatus".to_string(),
            json!(status.flatten()),
        );
    }
    Ok(not_kept(answer))
}

/// `POST /scheduled-maintenance/reach`.
pub(crate) async fn maintenance_event(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    picked(&state, &headers, &body, &MAINTENANCE_EVENT).await
}

/// `POST /scheduled-maintenance-template/reach`.
pub(crate) async fn maintenance_template(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    picked(&state, &headers, &body, &MAINTENANCE_TEMPLATE).await
}

async fn picked(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Value,
    record: &PickedPagesRecord,
) -> Result<Response, PlatformError> {
    let asked = Asked::new(state, headers)?;
    let (pages, id) = read_request(body, record)?;
    Ok(not_kept(asked.picked_pages(record, &pages, id).await?))
}

/// `POST /scheduled-maintenance/public-note-reach`: what a public note posted now on the event
/// does, for who may post or edit its notes.
pub(crate) async fn maintenance_public_note(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    let asked = Asked::new(&state, &headers)?;
    let event = body.get("eventId").and_then(read_id).ok_or_else(|| {
        bad_data(
            "This request names no event. Send the ID of the incident, episode or maintenance event as eventId.",
        )
    })?;
    Ok(not_kept(asked.maintenance_note(event).await?))
}

/// The status pages a request names, each once, and the record an Edit is editing
/// (`PickedStatusPagesReachBuilder.parseRequest`).
fn read_request(
    body: &Value,
    record: &PickedPagesRecord,
) -> Result<(Vec<Uuid>, Option<Uuid>), PlatformError> {
    let name = record.name;
    let Some(named) = body.get("statusPageIds").and_then(Value::as_array) else {
        return Err(bad_data(
            "This request names no status pages. Send the IDs of the status pages picked as statusPageIds.",
        ));
    };
    if named.len() > MAX_STATUS_PAGES {
        return Err(bad_data(&format!(
            "This request names more status pages than one {name} can be on. Send at most {MAX_STATUS_PAGES} IDs as statusPageIds."
        )));
    }
    let pages = named
        .iter()
        .map(read_id)
        .collect::<Option<BTreeSet<Uuid>>>()
        .ok_or_else(|| {
            bad_data(
                "This request names a status page by something that is not an ID. Send the IDs of the status pages picked as statusPageIds.",
            )
        })?;
    let id_key = record.id_key;
    let edited = match body.get(id_key) {
        None | Some(Value::Null) => None,
        Some(id) => Some(read_id(id).ok_or_else(|| {
            bad_data(&format!(
                "This request names the {name} by something that is not an ID. Send the ID of the {name} being edited as {id_key}, or leave it out."
            ))
        })?),
    };
    Ok((pages.into_iter().collect(), edited))
}

/// An ID, sent as text or as `{"_type": "ObjectID", "value": ...}`.
fn read_id(value: &Value) -> Option<Uuid> {
    let text = value
        .as_str()
        .or_else(|| value.get("value").and_then(Value::as_str))?;
    id_of(text.trim())
}

fn bad_data(message: &str) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.to_string(),
    }
}

fn refused(error: DbError) -> PlatformError {
    PlatformError::Thrown {
        code: error.exception_code(),
        message: error.to_string(),
    }
}

fn read_failed(error: sqlx::Error) -> PlatformError {
    PlatformError::Internal(format!("Database query failed: {error}"))
}

fn model(table: &str) -> Result<&'static PgTableDescriptor, PlatformError> {
    find_table(table).ok_or_else(|| PlatformError::Internal(format!("Unknown table: {table}")))
}

fn reason(reason: Option<&str>) -> Map<String, Value> {
    Map::from_iter([("nothingSentReason".to_string(), json!(reason))])
}

fn not_kept(answer: Map<String, Value>) -> Response {
    let mut headers = HeaderMap::new();
    insert_no_cache_headers(&mut headers);
    (headers, Json(Value::Object(answer))).into_response()
}

/// Who asks, in which project, and the database the answer is read from.
struct Asked<'a> {
    pool: &'a PgPool,
    service: PgService,
    props: &'a InteractionProps,
    project: Uuid,
}

impl<'a> Asked<'a> {
    fn new(
        state: &'a PlatformDomainState,
        headers: &'a RequestHeaders,
    ) -> Result<Self, PlatformError> {
        let (_, project) = assert_authenticated_project_principal(headers)?;
        let (Some(pool), Some(project)) = (state.store.pg_pool(), id_of(&project)) else {
            return Err(PlatformError::Internal(
                "Status pages are read from PostgreSQL, which this server has none of.".to_string(),
            ));
        };
        Ok(Self {
            pool,
            service: dashboard_pg_service(pool, state),
            props: headers.props()?,
            project,
        })
    }

    /// What `record` on `pages` does, for who may save it on them.
    async fn picked_pages(
        &self,
        record: &PickedPagesRecord,
        pages: &[Uuid],
        edited: Option<Uuid>,
    ) -> Result<Map<String, Value>, PlatformError> {
        self.assert_may_save(record, pages, edited).await?;
        if pages.is_empty() {
            return Ok(reason(Some(NO_STATUS_PAGES)));
        }
        self.assert_pages_of_project(pages, &InteractionProps::root())
            .await?;
        self.reason_of_pages(pages, record.shown_while).await
    }

    /// Whoever may create the record on the pages picked, or update the one being edited, with
    /// a page it is not on yet only one they may read (`assertCallerMayAsk`).
    async fn assert_may_save(
        &self,
        record: &PickedPagesRecord,
        pages: &[Uuid],
        edited: Option<Uuid>,
    ) -> Result<(), PlatformError> {
        if self.props.is_root || self.props.is_master_admin {
            return Ok(());
        }
        let table = model(record.table)?;
        let Some(id) = edited else {
            let picked: Vec<Value> = pages
                .iter()
                .map(|page| json!({ "_id": page.to_string() }))
                .collect();
            let draft = PgRow::from_iter([
                ("projectId".to_string(), json!(self.project.to_string())),
                ("statusPages".to_string(), Value::Array(picked)),
            ]);
            return self
                .service
                .check_caller_may_create(table, draft, self.props)
                .await
                .map_err(refused);
        };
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("statusPages".to_string(), json!({ "_id": true })),
        ]);
        let found = self
            .service
            .find_one_updatable_by_id(table, id, &select, self.props)
            .await
            .map_err(refused)?;
        let Some(found) = found else {
            let why = self
                .service
                .get_unwritten_by_id_error(table, id, self.props, DatabaseRequestType::Update)
                .await;
            return Err(refused(why));
        };
        let is_on: BTreeSet<Uuid> = found
            .get("statusPages")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(ou_db_pg::relation_id::read)
            .filter_map(|page| id_of(&page))
            .collect();
        let added: Vec<Uuid> = pages
            .iter()
            .copied()
            .filter(|page| !is_on.contains(page))
            .collect();
        self.assert_pages_of_project(&added, self.props).await
    }

    /// Every one of `pages` is the project's, read with `props`.
    async fn assert_pages_of_project(
        &self,
        pages: &[Uuid],
        props: &InteractionProps,
    ) -> Result<(), PlatformError> {
        if pages.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = pages.iter().map(Uuid::to_string).collect();
        let query = Map::from_iter([
            (
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids }),
            ),
            ("projectId".to_string(), json!(self.project.to_string())),
        ]);
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let limit = u32::try_from(pages.len()).unwrap_or(u32::MAX);
        let found = self
            .service
            .find_by(
                model("StatusPage")?,
                query,
                Some(&select),
                None,
                0,
                limit,
                props,
                false,
            )
            .await
            .map_err(refused)?;
        if found.rows.len() == pages.len() {
            return Ok(());
        }
        Err(bad_data(
            "One or more of these status pages were not found in this project.",
        ))
    }

    /// Of the project's `pages`, whether one shows this kind of record and whether one that does
    /// sends its subscribers anything (`PublicNoteReachBuilder.getStatusPagesReason`). As the
    /// notification jobs load them, an archived page and a blocked project's are left out.
    async fn reason_of_pages(
        &self,
        pages: &[Uuid],
        shown_while: &str,
    ) -> Result<Map<String, Value>, PlatformError> {
        let sql = format!(
            r#"SELECT count(*) > 0 AS "isShown",
                      COALESCE(bool_or(sp."sendSubscriberNotifications"), false) AS "isSending"
               FROM "StatusPage" sp
               INNER JOIN "Project" p ON p."_id" = sp."projectId"
               WHERE sp."_id" = ANY($1) AND sp."projectId" = $2 AND sp."deletedAt" IS NULL
                 AND NOT sp."isArchived" AND p."isBlocked" IS NOT TRUE AND sp."{shown_while}""#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(pages)
            .bind(self.project)
            .fetch_one(self.pool)
            .await
            .map_err(read_failed)?;
        let is_shown: bool = row.try_get("isShown").map_err(read_failed)?;
        let is_sending: bool = row.try_get("isSending").map_err(read_failed)?;
        Ok(reason(match (is_shown, is_sending) {
            (false, _) => Some(NO_STATUS_PAGES),
            (true, false) => Some("NotificationsOff"),
            (true, true) => None,
        }))
    }

    /// What a public note on the maintenance event does, worked out as its note job sends.
    async fn maintenance_note(&self, event: Uuid) -> Result<Map<String, Value>, PlatformError> {
        let of_event = |column: &str| {
            Map::from_iter([
                (column.to_string(), json!(event.to_string())),
                ("projectId".to_string(), json!(self.project.to_string())),
            ])
        };
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let readable = self
            .service
            .find_by(
                model("ScheduledMaintenance")?,
                of_event("_id"),
                Some(&select),
                None,
                0,
                1,
                self.props,
                false,
            )
            .await
            .map_err(refused)?;
        let not_found = || PlatformError::Thrown {
            code: ExceptionCode::NotFoundException,
            message: "Maintenance event not found.".to_string(),
        };
        if readable.rows.is_empty() {
            return Err(not_found());
        }
        self.assert_may_write_notes(of_event("scheduledMaintenanceId"))
            .await?;
        let row = sqlx::query(
            r#"SELECT sm."isVisibleOnStatusPage" IS NOT TRUE AS "isHidden",
                      COALESCE(sm."publishOnStatusPageAt" > now(), false) AS "isToCome",
                      ARRAY(SELECT j."statusPageId" FROM "ScheduledMaintenanceStatusPage" j
                            WHERE j."scheduledMaintenanceId" = sm."_id") AS "pages"
               FROM "ScheduledMaintenance" sm
               WHERE sm."_id" = $1 AND sm."projectId" = $2 AND sm."deletedAt" IS NULL"#,
        )
        .bind(event)
        .bind(self.project)
        .fetch_optional(self.pool)
        .await
        .map_err(read_failed)?
        .ok_or_else(not_found)?;
        if row.try_get("isHidden").map_err(read_failed)? {
            return Ok(reason(Some("HiddenFromStatusPages")));
        }
        if row.try_get("isToCome").map_err(read_failed)? {
            return Ok(reason(Some("NotPublishedYet")));
        }
        let pages: Vec<Uuid> = row.try_get("pages").map_err(read_failed)?;
        self.reason_of_pages(&pages, SHOWS_MAINTENANCE).await
    }

    /// Whoever may post a public note on the event, or edit one it has
    /// (`assertCallerMayWriteNotesOn`).
    async fn assert_may_write_notes(
        &self,
        notes_of_event: Map<String, Value>,
    ) -> Result<(), PlatformError> {
        if self.props.is_root || self.props.is_master_admin {
            return Ok(());
        }
        let notes = model("ScheduledMaintenancePublicNote")?;
        let may_post = self
            .service
            .check_caller_may_create(notes, notes_of_event.clone(), self.props)
            .await;
        match may_post {
            Ok(()) => return Ok(()),
            Err(error) if !is_refusal(&error) => return Err(refused(error)),
            Err(_) => {}
        }
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let written = self
            .service
            .find_by(
                notes,
                notes_of_event,
                Some(&select),
                None,
                0,
                MAX_STATUS_PAGES as u32,
                &InteractionProps::root(),
                false,
            )
            .await
            .map_err(refused)?;
        for id in written
            .rows
            .iter()
            .filter_map(|note| note.get("_id").and_then(ou_db_pg::relation_id::read))
            .filter_map(|id| id_of(&id))
        {
            match self
                .service
                .find_one_updatable_by_id(notes, id, &select, self.props)
                .await
            {
                Ok(Some(_)) => return Ok(()),
                Ok(None) => {}
                Err(error) if is_refusal(&error) => break,
                Err(error) => return Err(refused(error)),
            }
        }
        Err(PlatformError::Thrown {
            code: ExceptionCode::NotAuthorizedException,
            message: "You do not have permission to see where this maintenance event's public notes are shown. You need a permission that lets you post or edit them.".to_string(),
        })
    }
}

/// A permission check saying no, as opposed to failing.
const fn is_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_)
            | DbError::NotAuthenticated(_)
            | DbError::Forbidden(_)
            | DbError::NotFound(_)
            | DbError::BadData(_)
            | DbError::PaymentRequired(_)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    #[test]
    fn a_request_names_its_pages_and_the_record_by_their_ids() -> TestResult {
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let (pages, edited) = read_request(
            &json!({
                "statusPageIds": [
                    second.to_string().to_uppercase(),
                    { "_type": "ObjectID", "value": first.to_string() },
                    second.to_string(),
                ],
                "announcementId": first.to_string(),
            }),
            &ANNOUNCEMENT,
        )?;
        assert_eq!(pages.len(), 2);
        assert!(pages.contains(&first) && pages.contains(&second));
        assert_eq!(edited, Some(first));
        let (pages, edited) = read_request(
            &json!({ "statusPageIds": [], "announcementId": null }),
            &ANNOUNCEMENT,
        )?;
        assert!(pages.is_empty() && edited.is_none());

        let many: Vec<String> = (0..=MAX_STATUS_PAGES)
            .map(|_| Uuid::new_v4().to_string())
            .collect();
        for (body, says) in [
            (json!({}), "names no status pages"),
            (json!({ "statusPageIds": "all" }), "names no status pages"),
            (
                json!({ "statusPageIds": many }),
                "more status pages than one maintenance event can be on",
            ),
            (
                json!({ "statusPageIds": ["x"] }),
                "names a status page by something that is not an ID",
            ),
            (
                json!({ "statusPageIds": [], "scheduledMaintenanceId": 7 }),
                "names the maintenance event by something that is not an ID",
            ),
        ] {
            let refused = read_request(&body, &MAINTENANCE_EVENT);
            assert!(
                matches!(&refused, Err(PlatformError::Thrown { message, .. }) if message.contains(says)),
                "{says}: {refused:?}"
            );
        }
        Ok(())
    }
}
