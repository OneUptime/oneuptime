//! The status pages an incident's notification is sent for, read as the job that sends it reads
//! them (`ou-workers`, `status_page_subscribers`: `resolve_resources_by_page`,
//! `load_status_pages` and `resolve_status_page_url`).

use ou_db_pg::DbError;
use ou_tz::Tz;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

use super::database;

/// What stands under a page's emails when it has no words of its own for it.
const FOOTER: &str = "You are receiving this email because you subscribed to status updates.";

/// The resources that list one of the monitors, alone or in a monitor group.
const RESOURCES: &str = r#"SELECT DISTINCT r."statusPageId", r."_id", r."displayName"
    FROM "StatusPageResource" r
    WHERE r."projectId" = $1
      AND r."deletedAt" IS NULL
      AND (
          r."monitorId" = ANY($2::uuid[])
          OR r."monitorGroupId" IN (
              SELECT mgr."monitorGroupId"
              FROM "MonitorGroupResource" mgr
              WHERE mgr."monitorId" = ANY($2::uuid[])
                AND mgr."deletedAt" IS NULL
          )
      )"#;

const PAGES: &str = r#"SELECT p."_id", p."name", p."pageTitle",
           COALESCE(p."isPublicStatusPage", TRUE) AS "isPublic",
           p."logoFileId" IS NOT NULL AS "hasLogo",
           p."smtpConfigId", p."subscriberTimezones",
           COALESCE(p."defaultLanguage", 'en') AS "language",
           CASE WHEN p."enableCustomSubscriberEmailNotificationFooterText"
                THEN p."subscriberEmailNotificationFooterText" END AS "footer",
           COALESCE(p."sendSubscriberNotifications", TRUE) AS "isSending",
           COALESCE(p."showIncidentsOnStatusPage", TRUE) AS "showsIncidents",
           COALESCE(p."onlyShowScopedIncidents", TRUE) AS "showsOnlyScoped"
    FROM "StatusPage" p
    JOIN "Project" project
      ON project."_id" = p."projectId"
     AND project."deletedAt" IS NULL
     AND COALESCE(project."isBlocked", FALSE) = FALSE
    WHERE p."_id" = ANY($1::uuid[])
      AND p."projectId" = $2
      AND p."deletedAt" IS NULL
      AND COALESCE(p."isArchived", FALSE) = FALSE
    ORDER BY p."name" ASC, p."_id" ASC"#;

/// The domain a page is read at, the ones with a certificate first.
const DOMAIN: &str = r#"SELECT "fullDomain",
           COALESCE("isSslProvisioned", FALSE) OR COALESCE("isCustomCertificate", FALSE)
    FROM "StatusPageDomain"
    WHERE "statusPageId" = $1
      AND "deletedAt" IS NULL
      AND (COALESCE("isSslProvisioned", FALSE)
           OR COALESCE("isCustomCertificate", FALSE)
           OR COALESCE("isCnameVerified", FALSE))
    ORDER BY (COALESCE("isSslProvisioned", FALSE) OR COALESCE("isCustomCertificate", FALSE)) DESC,
             "createdAt" ASC
    LIMIT 1"#;

/// A status page that lists a monitor of the incident.
#[derive(Debug, Clone, Default)]
pub(super) struct StatusPage {
    pub(super) id: Uuid,
    /// What the project calls it.
    pub(super) name: String,
    /// What its visitors know it by: its title, or its name when it has none.
    pub(super) title: String,
    pub(super) is_public: bool,
    pub(super) has_logo: bool,
    /// The mail server it sends through; the server's own when it names none.
    pub(super) smtp_config_id: Option<Uuid>,
    /// The time zones it writes a date in; none when it chose none.
    pub(super) timezones: Vec<String>,
    /// The language of a subscriber who chose none.
    pub(super) language: String,
    pub(super) footer: String,
    /// 'Send Notifications to Subscribers' is on.
    pub(super) is_sending: bool,
    pub(super) shows_incidents: bool,
    /// It shows only the incidents that are limited to it.
    pub(super) shows_only_scoped: bool,
    /// The names of its resources the incident affects.
    pub(super) resources: Vec<String>,
}

impl StatusPage {
    /// The project's pages that list one of `monitors`, each with the resources it does so with.
    /// A page that is archived sends nothing, nor does one of a project that is blocked, so
    /// neither is among them. They come in the order an email names them in.
    pub(super) async fn listing(
        pool: &PgPool,
        project_id: Uuid,
        monitors: &[Uuid],
    ) -> Result<Vec<Self>, DbError> {
        let listed: Vec<(Uuid, Uuid, Option<String>)> = sqlx::query_as(RESOURCES)
            .bind(project_id)
            .bind(monitors)
            .fetch_all(pool)
            .await
            .map_err(database)?;
        let mut resources: HashMap<Uuid, Vec<String>> = HashMap::new();
        for (page_id, _, name) in listed {
            let name = name.unwrap_or_else(|| "Resource".to_owned());
            resources.entry(page_id).or_default().push(name);
        }
        let ids: Vec<Uuid> = resources.keys().copied().collect();
        let rows = sqlx::query(PAGES)
            .bind(&ids)
            .bind(project_id)
            .fetch_all(pool)
            .await
            .map_err(database)?;
        rows.iter()
            .map(|row| {
                let mut page = Self::read(row).map_err(database)?;
                page.resources = resources.remove(&page.id).unwrap_or_default();
                Ok(page)
            })
            .collect()
    }

    fn read(row: &PgRow) -> Result<Self, sqlx::Error> {
        let written = |column: &str| -> Result<Option<String>, sqlx::Error> {
            let text: Option<String> = row.try_get(column)?;
            Ok(text.filter(|text| !text.trim().is_empty()))
        };
        let name = row.try_get::<Option<String>, _>("name")?;
        let name = name.unwrap_or_default();
        let timezones: Option<Value> = row.try_get("subscriberTimezones")?;
        Ok(Self {
            id: row.try_get("_id")?,
            title: written("pageTitle")?.unwrap_or_else(|| name.clone()),
            name,
            is_public: row.try_get("isPublic")?,
            has_logo: row.try_get("hasLogo")?,
            smtp_config_id: row.try_get("smtpConfigId")?,
            timezones: known_timezones(timezones.as_ref()),
            language: row.try_get("language")?,
            footer: written("footer")?.unwrap_or_else(|| FOOTER.to_owned()),
            is_sending: row.try_get("isSending")?,
            shows_incidents: row.try_get("showsIncidents")?,
            shows_only_scoped: row.try_get("showsOnlyScoped")?,
            resources: Vec::new(),
        })
    }

    /// Where the page is read: on its own domain when it has one that works, else on `base_url`,
    /// this installation's address.
    pub(super) async fn url(&self, pool: &PgPool, base_url: &str) -> Result<String, DbError> {
        let domain: Option<(String, bool)> = sqlx::query_as(DOMAIN)
            .bind(self.id)
            .fetch_optional(pool)
            .await
            .map_err(database)?;
        if let Some((domain, has_certificate)) = domain {
            let domain = domain.trim().trim_end_matches('/');
            if !domain.is_empty() {
                let is_https = has_certificate || base_url.starts_with("https://");
                let scheme = if is_https { "https" } else { "http" };
                return Ok(format!("{scheme}://{domain}"));
            }
        }
        Ok(format!(
            "{}/status-page/{}",
            base_url.trim_end_matches('/'),
            self.id
        ))
    }
}

/// The time zones of `StatusPage.subscriberTimezones` there are, each once: written by their
/// names, or as the form's `{"value": name}`.
fn known_timezones(saved: Option<&Value>) -> Vec<String> {
    let mut known: Vec<String> = Vec::new();
    for zone in saved.and_then(Value::as_array).into_iter().flatten() {
        let name = zone
            .as_str()
            .or_else(|| zone.get("value").and_then(Value::as_str))
            .map(str::trim)
            .filter(|name| name.parse::<Tz>().is_ok());
        if let Some(name) = name.filter(|name| !known.iter().any(|known| known == name)) {
            known.push(name.to_owned());
        }
    }
    known
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_time_zone_is_read_as_either_form_saved_it() {
        let saved = json!([
            "Europe/Berlin",
            { "label": "Tokyo", "value": " Asia/Tokyo " },
            "Europe/Berlin",
            "Nowhere/Else",
            null,
            7,
        ]);
        assert_eq!(
            known_timezones(Some(&saved)),
            ["Europe/Berlin", "Asia/Tokyo"]
        );
        for none in [None, Some(json!(null)), Some(json!([])), Some(json!("UTC"))] {
            assert_eq!(known_timezones(none.as_ref()), Vec::<String>::new());
        }
    }
}
