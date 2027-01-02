//! Who a notification about an incident would reach (Node's `IncidentSubscriberAudienceBuilder`
//! and `IncidentStatusPageScope`): the status pages told, how many subscribers each has, and the
//! pages that are left out, with why.
//!
//! What it says is bounded by what the caller may read: only pages they may read are named, and
//! the others that are told are a number. Subscribers are counted and never read, so that no
//! address leaves the server.

use ou_db_pg::{find_table, relation_id, DbError, InteractionProps, PgService};
use ou_wire::LIMIT_PER_PROJECT;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::cmp::Ordering;
use std::collections::HashMap;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use super::database;
use super::request::IncidentDraft;
use super::status_page::StatusPage;
use crate::router::auth::tenant_holds_record_permission_group;

mod told;

pub(crate) use told::subscribers_told;

/// Who may see whom an incident's notifications would reach: whoever may declare an incident,
/// edit one or post a public note on one.
const PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "IncidentAdmin",
    "IncidentMember",
    "CreateProjectIncident",
    "EditProjectIncident",
    "CreateIncidentPublicNote",
];

const NOT_PERMITTED: &str = "You do not have permission to see who this incident's status page notifications would reach. You need one of these permissions: Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Create Incident, Edit Incident, Create Incident Public Note.";

/// How many subscribers of each page each channel reaches, by the rules a send keeps to: those
/// who confirmed and did not unsubscribe, and only the ones the page lets subscribe.
const SUBSCRIBERS: &str = r#"SELECT s."statusPageId",
           COUNT(*) FILTER (WHERE TRIM(s."subscriberEmail") <> ''),
           COUNT(*) FILTER (WHERE TRIM(s."subscriberPhone") <> ''),
           COUNT(*) FILTER (WHERE TRIM(s."slackIncomingWebhookUrl") <> ''),
           COUNT(*) FILTER (WHERE TRIM(s."microsoftTeamsIncomingWebhookUrl") <> ''),
           COUNT(*) FILTER (WHERE TRIM(s."subscriberWebhook") <> '')
    FROM "StatusPageSubscriber" s
    JOIN "StatusPage" p ON p."_id" = s."statusPageId" AND p."deletedAt" IS NULL
    CROSS JOIN LATERAL (
        SELECT LOWER(TRIM(COALESCE(s."subscriberEmail", ''))) AS "email",
               ARRAY(
                   SELECT LTRIM(listed."entry", '@')
                   FROM UNNEST(regexp_split_to_array(
                       LOWER(COALESCE(p."allowedSubscriberEmailDomains", '')), '[[:space:],;]+'
                   )) AS listed("entry")
                   WHERE LTRIM(listed."entry", '@') <> ''
               ) AS "domains"
    ) AS rule
    WHERE s."projectId" = $1
      AND s."statusPageId" = ANY($2::uuid[])
      AND s."isUnsubscribed" = FALSE
      AND s."isSubscriptionConfirmed" = TRUE
      AND s."deletedAt" IS NULL
      AND (
          p."limitSubscribersToPrivateUsers" IS NOT TRUE
          OR (
              rule."email" <> ''
              AND COALESCE(TRIM(s."subscriberPhone"), '') = ''
              AND COALESCE(TRIM(s."slackIncomingWebhookUrl"), '') = ''
              AND COALESCE(TRIM(s."microsoftTeamsIncomingWebhookUrl"), '') = ''
              AND COALESCE(TRIM(s."subscriberWebhook"), '') = ''
              AND EXISTS (
                  SELECT 1
                  FROM "StatusPagePrivateUser" u
                  WHERE u."statusPageId" = s."statusPageId"
                    AND u."deletedAt" IS NULL
                    AND LOWER(TRIM(u."email")) = rule."email"
              )
          )
      )
      AND (
          rule."email" = ''
          OR CARDINALITY(rule."domains") = 0
          OR EXISTS (
              SELECT 1
              FROM UNNEST(rule."domains") AS allowed("domain"),
                   SUBSTRING(rule."email" FROM '^[^@[:space:],;]+@([^@[:space:],;]+)$') AS its("domain")
              WHERE its."domain" = allowed."domain"
                 OR RIGHT(its."domain", LENGTH(allowed."domain") + 1) = '.' || allowed."domain"
          )
      )
    GROUP BY s."statusPageId""#;

/// Refuses a caller who holds none of the roles that may see an incident's audience in the
/// project: a block of one of them by a team is no grant of it, and one with no labels takes the
/// audience away.
pub(super) fn check_may_see(props: &InteractionProps, project_id: Uuid) -> Result<(), DbError> {
    let is_permitted = props.is_master_admin
        || props
            .tenant_access(&project_id.to_string())
            .is_some_and(|held| tenant_holds_record_permission_group(held, PERMISSIONS));
    if is_permitted {
        Ok(())
    } else {
        Err(DbError::NotAuthorized(NOT_PERMITTED.to_owned()))
    }
}

/// Where an incident reaches.
#[derive(Debug, Clone, Default)]
pub(super) struct Reach {
    monitors: Vec<Uuid>,
    /// The status pages it is limited to, when it is limited.
    scope: Option<Vec<Uuid>>,
    /// It is hidden from status pages, or private.
    is_hidden: bool,
}

/// Whether every one of `ids` is a row that `found` answers for.
async fn are_all_found(
    pool: &PgPool,
    found: &'static str,
    ids: &[Uuid],
    project_id: Uuid,
) -> Result<bool, DbError> {
    let found: i64 = sqlx::query_scalar(found)
        .bind(ids)
        .bind(project_id)
        .fetch_one(pool)
        .await
        .map_err(database)?;
    Ok(usize::try_from(found).ok() == Some(ids.len()))
}

impl Reach {
    /// Of an incident that is being declared, whose monitors and status pages all have to be the
    /// project's, and whose monitors are ones the caller could declare it with: those they may
    /// read, for whoever may read some. One they may not read and one that is none are answered
    /// alike. A status page they may not read is counted ([`Audience::of`]).
    pub(super) async fn of_draft(
        pool: &PgPool,
        service: &PgService,
        project_id: Uuid,
        props: &InteractionProps,
        draft: &IncidentDraft,
    ) -> Result<Self, DbError> {
        let monitors = r#"SELECT COUNT(*) FROM "Monitor"
            WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2 AND "deletedAt" IS NULL"#;
        let monitors_not_found = || {
            DbError::BadData(
                "One or more of these monitors were not found in this project.".to_owned(),
            )
        };
        if !are_all_found(pool, monitors, &draft.monitor_ids, project_id).await? {
            return Err(monitors_not_found());
        }
        let incidents = find_table("Incident").ok_or_else(table_missing)?;
        let named = Map::from_iter([("monitors".to_owned(), json!(draft.monitor_ids))]);
        match service
            .check_named_records_of(incidents, &named, props)
            .await
        {
            Err(DbError::BadData(_)) => return Err(monitors_not_found()),
            checked => checked?,
        }
        let pages = r#"SELECT COUNT(*) FROM "StatusPage"
            WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2 AND "deletedAt" IS NULL"#;
        if !are_all_found(pool, pages, &draft.status_page_ids, project_id).await? {
            return Err(DbError::BadData(
                "One or more of these status pages were not found in this project.".to_owned(),
            ));
        }
        Ok(Self {
            monitors: draft.monitor_ids.clone(),
            scope: (!draft.status_page_ids.is_empty()).then(|| draft.status_page_ids.clone()),
            is_hidden: false,
        })
    }

    /// Of an incident that exists. It is read as the caller first: one they may not read, one of
    /// another project and one that is none are answered alike.
    pub(super) async fn of_incident(
        pool: &PgPool,
        service: &PgService,
        project_id: Uuid,
        props: &InteractionProps,
        incident_id: Uuid,
    ) -> Result<Self, DbError> {
        let not_found = || DbError::NotFound("Incident not found".to_owned());
        let asked = columns(&["_id", "isVisibleOnStatusPage", "isPrivate"]);
        let query = where_id_and_project(json!(incident_id), project_id);
        let found = service
            .find_by(
                find_table("Incident").ok_or_else(table_missing)?,
                query,
                Some(&asked),
                None,
                0,
                1,
                props,
                false,
            )
            .await?;
        if found.rows.is_empty() {
            return Err(not_found());
        }
        // Where it reaches is read as OneUptime, now that the caller is known to read it.
        let (is_visible, is_private, is_scoped): (bool, bool, bool) = sqlx::query_as(
            r#"SELECT COALESCE("isVisibleOnStatusPage", FALSE),
                      COALESCE("isPrivate", FALSE),
                      COALESCE("isScopedToStatusPages", FALSE)
               FROM "Incident"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(database)?
        .ok_or_else(not_found)?;
        let monitors = sqlx::query_scalar(
            r#"SELECT DISTINCT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1"#,
        )
        .bind(incident_id)
        .fetch_all(pool)
        .await
        .map_err(database)?;
        // The switch decides and not the list: a limited incident whose pages were all deleted
        // reaches none.
        let scope = if is_scoped {
            let pages = sqlx::query_scalar(
                r#"SELECT DISTINCT "statusPageId" FROM "IncidentStatusPage" WHERE "incidentId" = $1"#,
            )
            .bind(incident_id)
            .fetch_all(pool)
            .await
            .map_err(database)?;
            Some(pages)
        } else {
            None
        };
        Ok(Self {
            monitors,
            scope,
            is_hidden: !is_visible || is_private,
        })
    }

    /// Why this incident is not told through a page that lists its monitors.
    fn exclusion(&self, page: &StatusPage) -> Option<Exclusion> {
        match &self.scope {
            Some(scope) if !scope.contains(&page.id) => Some(Exclusion::OutsideIncidentScope),
            None if page.shows_only_scoped => Some(Exclusion::OnlyShowsScopedIncidents),
            _ if !page.is_sending => Some(Exclusion::NotificationsOff),
            _ if !page.shows_incidents => Some(Exclusion::HidesIncidents),
            _ => None,
        }
    }
}

/// Why a status page that lists the incident's monitors is not told
/// (`IncidentSubscriberAudienceExclusionReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
enum Exclusion {
    OutsideIncidentScope,
    OnlyShowsScopedIncidents,
    NotificationsOff,
    HidesIncidents,
}

/// Why nothing will be sent, whatever the email would look like
/// (`SubscriberNotificationPreviewNothingSentReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(super) enum NothingSent {
    NoMonitors,
    HiddenFromStatusPages,
    PrivateIncident,
    NotifyOff,
    NoStatusPages,
    NotificationsOff,
}

impl NothingSent {
    /// What somebody who asks for a test is told.
    pub(super) const fn sentence(self) -> &'static str {
        match self {
            Self::NoMonitors => "Nothing would be sent: no monitors are attached to this incident.",
            Self::HiddenFromStatusPages => {
                "Nothing would be sent: this incident is hidden from status pages."
            }
            Self::PrivateIncident => {
                "Nothing would be sent: private incidents are hidden from all status pages."
            }
            Self::NotifyOff => "Nothing would be sent: 'Notify Status Page Subscribers' is off.",
            Self::NoStatusPages => "Nothing would be sent: no status page shows this incident now.",
            Self::NotificationsOff => "Nothing would be sent: the status pages that show this incident do not send notifications to their subscribers.",
        }
    }
}

/// The subscribers of a page, by channel: up to as many are told, since some chose which
/// resources and events they hear about.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SubscriberCounts {
    email: i64,
    sms: i64,
    slack: i64,
    microsoft_teams: i64,
    webhook: i64,
}

/// A page that is told, by the name the caller knows it by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ToldPage {
    pub(super) status_page_id: Uuid,
    pub(super) name: String,
    pub(super) subscriber_counts: SubscriberCounts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExcludedPage {
    status_page_id: Uuid,
    name: String,
    reason: Exclusion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct NamedPage {
    status_page_id: Uuid,
    name: String,
}

/// Who would be told, as "Will notify" shows it (`IncidentSubscriberAudienceResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Audience {
    has_monitors: bool,
    is_scoped: bool,
    is_hidden_from_status_pages: bool,
    pub(super) status_pages: Vec<ToldPage>,
    /// How many more are told that the caller may not read.
    hidden_status_page_count: usize,
    excluded_status_pages: Vec<ExcludedPage>,
    selected_status_pages_not_listing_monitors: Vec<NamedPage>,
    /// Whether any page shows the incident, one that tells nobody and one the caller may not
    /// read included.
    #[serde(skip)]
    is_shown: bool,
}

impl Audience {
    /// Who hears of an incident that reaches as far as `reach`; and the pages told that the
    /// caller may read, in the order an email names them in.
    pub(super) async fn of(
        reach: &Reach,
        pool: &PgPool,
        service: &PgService,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<(Self, Vec<StatusPage>), DbError> {
        // An incident on no monitor reaches no page, nor does one limited to none.
        let reaches_none =
            reach.monitors.is_empty() || reach.scope.as_ref().is_some_and(Vec::is_empty);
        let listing = if reaches_none {
            Vec::new()
        } else {
            StatusPage::listing(pool, project_id, &reach.monitors).await?
        };
        let not_listing: Vec<Uuid> = reach
            .scope
            .iter()
            .flatten()
            .filter(|id| !listing.iter().any(|page| page.id == **id))
            .copied()
            .collect();
        let named: Vec<Uuid> = listing.iter().map(|page| page.id).collect();
        let named = [named, not_listing.clone()].concat();
        let names = readable_names(service, project_id, props, &named).await?;

        let is_shown = listing.iter().any(|page| {
            matches!(
                reach.exclusion(page),
                None | Some(Exclusion::NotificationsOff)
            ) && page.shows_incidents
        });
        let mut in_order: Vec<&StatusPage> = listing.iter().collect();
        in_order.sort_by(|a, b| by_name(page_name(a), page_name(b)).then(a.id.cmp(&b.id)));
        let mut told = Vec::new();
        let mut hidden_status_page_count = 0;
        let mut excluded_status_pages = Vec::new();
        for page in in_order {
            match (reach.exclusion(page), names.get(&page.id)) {
                (Some(reason), Some(name)) => excluded_status_pages.push(ExcludedPage {
                    status_page_id: page.id,
                    name: name.clone(),
                    reason,
                }),
                (None, Some(name)) => told.push(ToldPage {
                    status_page_id: page.id,
                    name: name.clone(),
                    subscriber_counts: SubscriberCounts::default(),
                }),
                (None, None) => hidden_status_page_count += 1,
                (Some(_), None) => {}
            }
        }
        let counts = count_subscribers(pool, project_id, &told).await?;
        for page in &mut told {
            page.subscriber_counts = counts
                .get(&page.status_page_id)
                .copied()
                .unwrap_or_default();
        }
        let mut selected: Vec<NamedPage> = not_listing
            .into_iter()
            .filter_map(|id| {
                Some(NamedPage {
                    status_page_id: id,
                    name: names.get(&id)?.clone(),
                })
            })
            .collect();
        selected.sort_by(|a, b| by_name(&a.name, &b.name));

        let audience = Self {
            has_monitors: !reach.monitors.is_empty(),
            is_scoped: reach.scope.is_some(),
            is_hidden_from_status_pages: reach.is_hidden,
            status_pages: told,
            hidden_status_page_count,
            excluded_status_pages,
            selected_status_pages_not_listing_monitors: selected,
            is_shown,
        };
        let told = |page: &StatusPage| {
            let mut told = audience.status_pages.iter();
            told.any(|told| told.status_page_id == page.id)
        };
        let pages = listing.into_iter().filter(told).collect();
        Ok((audience, pages))
    }

    /// Why nobody is told, in the order the sending job finds it out; `draft` is why an incident
    /// that is being declared will tell nobody.
    pub(super) fn nothing_sent(&self, draft: Option<NothingSent>) -> Option<NothingSent> {
        if !self.has_monitors {
            return Some(NothingSent::NoMonitors);
        }
        if self.is_hidden_from_status_pages {
            return Some(NothingSent::HiddenFromStatusPages);
        }
        draft.or_else(|| {
            let is_nobody_told = self.status_pages.is_empty() && self.hidden_status_page_count == 0;
            is_nobody_told.then_some(if self.is_shown {
                NothingSent::NotificationsOff
            } else {
                NothingSent::NoStatusPages
            })
        })
    }
}

fn table_missing() -> DbError {
    DbError::Database("a table of an incident's audience is missing".to_owned())
}

fn columns(names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .map(|name| ((*name).to_owned(), Value::Bool(true)))
        .collect()
}

fn where_id_and_project(id: Value, project_id: Uuid) -> Map<String, Value> {
    Map::from_iter([
        ("_id".to_owned(), id),
        ("projectId".to_owned(), json!(project_id)),
    ])
}

/// The names of those of `ids` the caller may read, by their own permissions and so by the labels
/// status pages are kept to. Somebody who may read no status page at all may read none of them.
async fn readable_names(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, String>, DbError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let any = json!({ "_type": "Includes", "value": ids });
    let limit = u32::try_from(ids.len()).unwrap_or(LIMIT_PER_PROJECT);
    let found = service
        .find_by(
            find_table("StatusPage").ok_or_else(table_missing)?,
            where_id_and_project(any, project_id),
            Some(&columns(&["_id", "name"])),
            None,
            0,
            limit.min(LIMIT_PER_PROJECT),
            props,
            false,
        )
        .await;
    let found = match found {
        Ok(found) => found.rows,
        Err(DbError::NotAuthorized(_)) => return Ok(HashMap::new()),
        Err(error) => return Err(error),
    };
    Ok(found
        .iter()
        .filter_map(|page| {
            let id = page.get("_id").and_then(relation_id::read)?;
            let name = page.get("name").and_then(Value::as_str).map(str::trim);
            let name = name.filter(|name| !name.is_empty());
            Some((
                Uuid::try_parse(&id).ok()?,
                name.unwrap_or("Untitled status page").to_owned(),
            ))
        })
        .collect())
}

async fn count_subscribers(
    pool: &PgPool,
    project_id: Uuid,
    pages: &[ToldPage],
) -> Result<HashMap<Uuid, SubscriberCounts>, DbError> {
    if pages.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<Uuid> = pages.iter().map(|page| page.status_page_id).collect();
    let counted: Vec<(Uuid, i64, i64, i64, i64, i64)> = sqlx::query_as(SUBSCRIBERS)
        .bind(project_id)
        .bind(&ids)
        .fetch_all(pool)
        .await
        .map_err(database)?;
    Ok(counted
        .into_iter()
        .map(|(id, email, sms, slack, microsoft_teams, webhook)| {
            let counts = SubscriberCounts {
                email,
                sms,
                slack,
                microsoft_teams,
                webhook,
            };
            (id, counts)
        })
        .collect())
}

/// What a page is put in order by: its name, or its title when it has none.
fn page_name(page: &StatusPage) -> &str {
    if page.name.trim().is_empty() {
        &page.title
    } else {
        &page.name
    }
}

/// Names in the order they are looked for: "Page 2" before "Page 10", whatever their case and
/// their accents (`localeCompare` with `sensitivity: "base"` and `numeric: true`).
fn by_name(a: &str, b: &str) -> Ordering {
    name_key(a).cmp(&name_key(b))
}

/// A name in pieces: a number is one, by its length and its digits, and any other character is
/// one of its own. White space is before punctuation, that before numbers, and those before
/// letters.
fn name_key(name: &str) -> Vec<(u8, usize, String)> {
    let mut key: Vec<(u8, usize, String)> = Vec::new();
    let mut is_in_number = false;
    let letters = name.trim().nfd().filter(|ch| !is_combining_mark(*ch));
    for ch in letters.flat_map(char::to_lowercase) {
        if ch.is_ascii_digit() {
            if !is_in_number {
                key.push((2, 0, String::new()));
            }
            if let Some((_, length, digits)) = key.last_mut() {
                if ch != '0' || !digits.is_empty() {
                    digits.push(ch);
                    *length += 1;
                }
            }
        } else {
            let kind = match ch {
                _ if ch.is_whitespace() => 0,
                _ if ch.is_alphanumeric() => 3,
                _ => 1,
            };
            key.push((kind, 0, ch.to_string()));
        }
        is_in_number = ch.is_ascii_digit();
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_in_the_order_they_are_looked_for() {
        let mut names = [
            "page 10",
            "Zürich",
            "Page 2",
            "",
            "page 010 b",
            "Éire",
            "eastern",
            "Zurich 2",
            "_old",
            "2nd",
            "Page  1",
            "page 02a",
        ];
        names.sort_by(|a, b| by_name(a, b));
        assert_eq!(
            names,
            [
                "",
                "_old",
                "2nd",
                "eastern",
                "Éire",
                "Page  1",
                "Page 2",
                "page 02a",
                "page 10",
                "page 010 b",
                "Zürich",
                "Zurich 2",
            ]
        );
        assert_eq!(by_name("Café 007", " cafe 7 "), Ordering::Equal);
    }

    fn page(change: impl Fn(&mut StatusPage)) -> StatusPage {
        let mut page = StatusPage {
            id: Uuid::from_u128(1),
            is_sending: true,
            shows_incidents: true,
            ..StatusPage::default()
        };
        change(&mut page);
        page
    }

    #[test]
    fn a_page_is_left_out_for_the_first_reason_there_is() {
        let everywhere = Reach::default();
        let limited_to = |id: u128| Reach {
            scope: Some(vec![Uuid::from_u128(id)]),
            ..Reach::default()
        };
        let quiet = |page: &mut StatusPage| {
            page.is_sending = false;
            page.shows_incidents = false;
        };
        for (reach, page, exclusion) in [
            (&everywhere, page(|_| {}), None),
            (
                &everywhere,
                page(|page| {
                    page.shows_only_scoped = true;
                    quiet(page);
                }),
                Some(Exclusion::OnlyShowsScopedIncidents),
            ),
            (&everywhere, page(quiet), Some(Exclusion::NotificationsOff)),
            (
                &everywhere,
                page(|page| page.shows_incidents = false),
                Some(Exclusion::HidesIncidents),
            ),
            (
                &limited_to(1),
                page(|page| page.shows_only_scoped = true),
                None,
            ),
            (
                &limited_to(2),
                page(|page| page.shows_only_scoped = true),
                Some(Exclusion::OutsideIncidentScope),
            ),
        ] {
            assert_eq!(reach.exclusion(&page), exclusion, "{reach:?} {page:?}");
        }
    }

    #[test]
    fn nothing_is_sent_for_the_first_reason_there_is() {
        let told = ToldPage {
            status_page_id: Uuid::from_u128(1),
            name: "Shop".to_owned(),
            subscriber_counts: SubscriberCounts::default(),
        };
        let audience = Audience {
            has_monitors: true,
            is_scoped: false,
            is_hidden_from_status_pages: false,
            status_pages: vec![told],
            hidden_status_page_count: 0,
            excluded_status_pages: Vec::new(),
            selected_status_pages_not_listing_monitors: Vec::new(),
            is_shown: true,
        };
        assert_eq!(audience.nothing_sent(None), None);
        let draft = Some(NothingSent::NotifyOff);
        assert_eq!(audience.nothing_sent(draft), draft);

        let hidden = Audience {
            is_hidden_from_status_pages: true,
            ..audience.clone()
        };
        assert_eq!(
            hidden.nothing_sent(draft),
            Some(NothingSent::HiddenFromStatusPages)
        );
        let on_no_monitor = Audience {
            has_monitors: false,
            ..hidden
        };
        assert_eq!(
            on_no_monitor.nothing_sent(draft),
            Some(NothingSent::NoMonitors)
        );

        let nobody = Audience {
            status_pages: Vec::new(),
            ..audience
        };
        assert_eq!(
            nobody.nothing_sent(None),
            Some(NothingSent::NotificationsOff)
        );
        let nowhere = Audience {
            is_shown: false,
            ..nobody.clone()
        };
        assert_eq!(nowhere.nothing_sent(None), Some(NothingSent::NoStatusPages));
        // A page that is told and that the caller may not read is one all the same.
        let elsewhere = Audience {
            hidden_status_page_count: 1,
            ..nobody
        };
        assert_eq!(elsewhere.nothing_sent(None), None);
    }
}
