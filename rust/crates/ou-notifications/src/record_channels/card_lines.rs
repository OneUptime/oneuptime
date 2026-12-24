//! Who is on a record, and what it came from, on its Created card (Node's
//! `WorkspaceCreatedCardLines` and `WorkspaceCreatedCardFacts`):
//!
//! > 👤 Incident Commander: **Ana Lee** · Scribe: **Bob Ray**
//! > 👥 Owners: **Overseers** (team) and **Ana Lee**
//! > 🔗 Linked alert: **[Alert ALT-69](…)**: Checkout latency
//! > 🚨 Declared by Alert Incident Rule **Checkout**
//!
//! An incident has all four, each when it has something to say; an alert, an episode and a
//! maintenance event have their owners. Each line comes with what it says (its facts): a message
//! that would only say it again is not posted under the card.

use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::card_facts;
use ou_model_hooks::feed::{user_text, FEED_NOBODY_NAMED};
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use super::record::{dashboard_link, owner_tables};

/// The most people, teams or alerts a line names: the rest are counted.
const MOST_NAMED_IN_A_LINE: usize = 8;

/// The most rows of each kind read for a card.
const MOST_ROWS_READ: i64 = 100;

/// What a record's Created card says of who is on it.
#[derive(Debug, Clone, Default)]
pub(crate) struct CardLines {
    /// Each one line of small text, as Markdown.
    pub(crate) lines: Vec<String>,
    /// What the lines say, kept with the card where it is posted.
    pub(crate) facts: Vec<String>,
}

/// "a, b and c", or "a, b and 3 more" of `total`.
fn join_with_more(named: &[MarkdownText], total: usize) -> MarkdownText {
    let args: Vec<MarkdownArg<'_>> = named.iter().map(MarkdownArg::Markdown).collect();
    let more = total.saturating_sub(named.len());
    if more > 0 {
        let more = more.to_string();
        return FeedMarkdown::template(
            &["", " and ", " more"],
            &[
                MarkdownArg::Markdown(&FeedMarkdown::join(&args, ", ")),
                MarkdownArg::Text(&more),
            ],
        );
    }
    match args.split_last() {
        None => MarkdownText::default(),
        Some((last, [])) => FeedMarkdown::template(&["", ""], &[*last]),
        Some((last, first)) => FeedMarkdown::template(
            &["", " and ", ""],
            &[
                MarkdownArg::Markdown(&FeedMarkdown::join(first, ", ")),
                *last,
            ],
        ),
    }
}

/// A read of a card's lines.
struct Reader<'a> {
    pool: &'a PgPool,
    service: &'a PgService,
    base_url: &'a str,
    record: &'a WorkspaceRecord,
    id: Uuid,
}

impl Reader<'_> {
    /// A person as a channel line names them: never by their address.
    async fn name(&self, user_id: Uuid) -> String {
        let named = user_text(
            self.service,
            &user_id.to_string(),
            Some(&self.record.project_id),
        )
        .await;
        named
            .ok()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| FEED_NOBODY_NAMED.to_string())
    }

    /// An incident's roles and who holds each, its primary roles first, then in the order given.
    async fn roles(&self, card: &mut CardLines) -> Result<(), sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT m."userId", m."incidentRoleId", r."name"
               FROM "IncidentMember" m
               JOIN "IncidentRole" r ON r."_id" = m."incidentRoleId"
               WHERE m."incidentId" = $1 AND m."deletedAt" IS NULL
               ORDER BY COALESCE(r."isPrimaryRole", FALSE) DESC, m."createdAt"
               LIMIT $2"#,
        )
        .bind(self.id)
        .bind(MOST_ROWS_READ)
        .fetch_all(self.pool)
        .await?;
        let mut held: Vec<(Uuid, String, Vec<MarkdownText>)> = Vec::new();
        for (at, row) in rows.iter().enumerate() {
            let (user_id, role_id): (Uuid, Uuid) =
                (row.try_get("userId")?, row.try_get("incidentRoleId")?);
            card.facts
                .push(card_facts::role(&role_id.to_string(), &user_id.to_string()));
            if at >= MOST_NAMED_IN_A_LINE {
                continue;
            }
            let role = row
                .try_get::<Option<String>, _>("name")?
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| "Role".to_string());
            let name = self.name(user_id).await;
            let name = FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(&name)]);
            match held.iter_mut().find(|(known, ..)| *known == role_id) {
                Some((.., names)) => names.push(name),
                None => held.push((role_id, role, vec![name])),
            }
        }
        let parts: Vec<MarkdownText> = held
            .iter()
            .map(|(_, role, names)| {
                FeedMarkdown::template(
                    &["", ": ", ""],
                    &[
                        MarkdownArg::Text(role),
                        MarkdownArg::Markdown(&join_with_more(names, names.len())),
                    ],
                )
            })
            .collect();
        if parts.is_empty() {
            return Ok(());
        }
        let args: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
        let mut line = format!("👤 {}", FeedMarkdown::join(&args, " · ").as_str());
        let more = rows.len().saturating_sub(MOST_NAMED_IN_A_LINE);
        if more > 0 {
            line.push_str(&format!(", and {more} more"));
        }
        card.lines.push(line);
        Ok(())
    }

    /// The teams that own the record, then the people, in the order each was added.
    async fn owners(&self, card: &mut CardLines) -> Result<(), sqlx::Error> {
        let Some((users, teams, column)) = owner_tables(self.record.event_type) else {
            return Ok(());
        };
        let team_rows = sqlx::query(AssertSqlSafe(format!(
            r#"SELECT t."_id", t."name" FROM "{teams}" o
               JOIN "Team" t ON t."_id" = o."teamId" AND t."deletedAt" IS NULL
               WHERE o."{column}" = $1 AND o."deletedAt" IS NULL
               GROUP BY t."_id", t."name" ORDER BY MIN(o."createdAt") LIMIT $2"#
        )))
        .bind(self.id)
        .bind(MOST_ROWS_READ)
        .fetch_all(self.pool)
        .await?;
        let user_ids: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT u."_id" FROM "{users}" o
               JOIN "User" u ON u."_id" = o."userId" AND u."deletedAt" IS NULL
               WHERE o."{column}" = $1 AND o."deletedAt" IS NULL
               GROUP BY u."_id" ORDER BY MIN(o."createdAt") LIMIT $2"#
        )))
        .bind(self.id)
        .bind(MOST_ROWS_READ)
        .fetch_all(self.pool)
        .await?;
        let total = team_rows.len() + user_ids.len();
        if total == 0 {
            return Ok(());
        }
        let mut named: Vec<MarkdownText> = Vec::new();
        for row in &team_rows {
            card.facts.push(card_facts::owner_team(
                &row.try_get::<Uuid, _>("_id")?.to_string(),
            ));
            let name = row
                .try_get::<Option<String>, _>("name")?
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Unnamed team".to_string());
            named.push(FeedMarkdown::template(
                &["**", "** (team)"],
                &[MarkdownArg::Text(&name)],
            ));
        }
        for user_id in user_ids {
            card.facts
                .push(card_facts::owner_user(&user_id.to_string()));
            if named.len() < MOST_NAMED_IN_A_LINE {
                let name = self.name(user_id).await;
                named.push(FeedMarkdown::template(
                    &["**", "**"],
                    &[MarkdownArg::Text(&name)],
                ));
            }
        }
        named.truncate(MOST_NAMED_IN_A_LINE);
        card.lines.push(format!(
            "👥 Owners: {}",
            join_with_more(&named, total).as_str()
        ));
        Ok(())
    }

    /// The alerts linked to an incident: the ones it was declared from first. A private alert's
    /// title is not said.
    async fn linked_alerts(&self, card: &mut CardLines) -> Result<(), sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT a."_id", a."title", COALESCE(a."isPrivate", FALSE) AS "isPrivate",
                      COALESCE(NULLIF(a."alertNumberWithPrefix", ''),
                               '#' || a."alertNumber"::text, '') AS "number"
               FROM "IncidentAlert" l
               JOIN "Alert" a ON a."_id" = l."alertId" AND a."deletedAt" IS NULL
               WHERE l."incidentId" = $1 AND l."deletedAt" IS NULL
               GROUP BY a."_id" ORDER BY MIN(l."createdAt") LIMIT $2"#,
        )
        .bind(self.id)
        .bind(MOST_ROWS_READ)
        .fetch_all(self.pool)
        .await?;
        let mut named: Vec<MarkdownText> = Vec::new();
        for (at, row) in rows.iter().enumerate() {
            let id: Uuid = row.try_get("_id")?;
            card.facts.push(card_facts::linked_alert(&id.to_string()));
            if at >= MOST_NAMED_IN_A_LINE {
                continue;
            }
            let label = format!("Alert {}", row.try_get::<String, _>("number")?);
            let link = dashboard_link(
                self.base_url,
                &WorkspaceRecord::new(
                    self.record.project_id.clone(),
                    WorkspaceEventType::Alert,
                    id.to_string(),
                ),
            );
            named.push(FeedMarkdown::template(
                &["**[", "](", ")**"],
                &[MarkdownArg::Text(label.trim()), MarkdownArg::Text(&link)],
            ));
        }
        let [row] = rows.as_slice() else {
            if !rows.is_empty() {
                card.lines.push(format!(
                    "🔗 Linked alerts: {}",
                    join_with_more(&named, rows.len()).as_str()
                ));
            }
            return Ok(());
        };
        let about = if row.try_get::<bool, _>("isPrivate")? {
            FeedMarkdown::template(&[" (private alert)"], &[])
        } else {
            let title = row
                .try_get::<Option<String>, _>("title")?
                .unwrap_or_default();
            let title = match title.trim() {
                "" => "No title",
                title => title,
            };
            FeedMarkdown::template(&[": ", ""], &[MarkdownArg::Text(title)])
        };
        card.lines.push(format!(
            "🔗 Linked alert: {}{}",
            join_with_more(&named, 1).as_str(),
            about.as_str()
        ));
        Ok(())
    }

    /// The alert incident rule that declared an incident.
    async fn alert_incident_rule(&self, card: &mut CardLines) -> Result<(), sqlx::Error> {
        let rule = sqlx::query(
            r#"SELECT r."_id", r."name" FROM "Incident" i
               JOIN "AlertIncidentRule" r ON r."_id" = i."alertIncidentRuleId"
               WHERE i."_id" = $1"#,
        )
        .bind(self.id)
        .fetch_optional(self.pool)
        .await?;
        let Some(rule) = rule else {
            return Ok(());
        };
        let name = rule
            .try_get::<Option<String>, _>("name")?
            .unwrap_or_default();
        if name.trim().is_empty() {
            return Ok(());
        }
        card.facts.push(card_facts::alert_incident_rule(
            &rule.try_get::<Uuid, _>("_id")?.to_string(),
        ));
        card.lines.push(
            FeedMarkdown::template(
                &["🚨 Declared by Alert Incident Rule **", "**"],
                &[MarkdownArg::Text(name.trim())],
            )
            .into_string(),
        );
        Ok(())
    }
}

/// Who holds which role on an incident, as its card's line says it; none when nobody does.
pub(crate) async fn roles(
    pool: &PgPool,
    service: &PgService,
    incident: &WorkspaceRecord,
) -> Option<String> {
    let reader = Reader {
        pool,
        service,
        base_url: "",
        record: incident,
        id: Uuid::try_parse(&incident.id).ok()?,
    };
    let mut card = CardLines::default();
    if let Err(error) = reader.roles(&mut card).await {
        tracing::warn!(%error, "Could not read who holds an incident's roles.");
    }
    card.lines.pop()
}

/// What a record's Created card says of who is on it now, and what it came from. A part that
/// cannot be read is left out, with its facts, so the messages that say it are posted.
pub(crate) async fn read(
    pool: &PgPool,
    service: &PgService,
    base_url: &str,
    record: &WorkspaceRecord,
) -> CardLines {
    let mut card = CardLines::default();
    let Ok(id) = Uuid::try_parse(&record.id) else {
        return card;
    };
    let reader = Reader {
        pool,
        service,
        base_url,
        record,
        id,
    };
    let is_incident = record.event_type == WorkspaceEventType::Incident;
    let or_logged = |part: &str, read: Result<(), sqlx::Error>| {
        if let Err(error) = read {
            tracing::error!(
                record_id = %record.id,
                error = %error,
                "the {part} of a record's Created card could not be read; the card leaves them out"
            );
        }
    };
    if is_incident {
        or_logged("roles", reader.roles(&mut card).await);
    }
    or_logged("owners", reader.owners(&mut card).await);
    if is_incident {
        let before = card.facts.len();
        or_logged("linked alerts", reader.linked_alerts(&mut card).await);
        // A rule declares an incident from alerts: one with none linked is not asked.
        if card.facts.len() > before {
            or_logged(
                "alert incident rule",
                reader.alert_incident_rule(&mut card).await,
            );
        }
    }
    card
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_names_some_and_counts_the_rest() {
        let named: Vec<MarkdownText> = ["a", "b", "c"]
            .iter()
            .map(|name| FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(name)]))
            .collect();
        for (named, total, said) in [
            (&named[..0], 0, ""),
            (&named[..1], 1, "a"),
            (&named[..2], 2, "a and b"),
            (&named[..], 3, "a, b and c"),
            (&named[..], 5, "a, b, c and 2 more"),
        ] {
            assert_eq!(join_with_more(named, total).as_str(), said);
        }
    }
}
