//! What the subscribers of a status page are told, whoever writes it: the job that sends a
//! notification (`ou-workers`, `status_page_subscribers`) or the preview of one. OneUptime's own
//! names of states and severities in the reader's language, the subject of each email, and the
//! resources something affects by the groups of the page.

use ou_i18n::ServerTranslator;
use ou_markdown::escape::safe_html_escape;
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

mod values;

pub use values::{MessageValue, TemplateValues};

/// What stands under a status page's emails when it has no custom footer text enabled
/// (`DEFAULT_SUBSCRIBER_EMAIL_FOOTER_TEXT` in
/// `packages/Common/Types/StatusPage/SubscriberEmailFooter.ts`).
pub const DEFAULT_SUBSCRIBER_EMAIL_FOOTER_TEXT: &str =
    "This is an automated email sent to you because you are subscribed to this Status Page.";

/// The footer line for a status page's subscriber email: the page's own custom text as written
/// when enabled and non-empty, otherwise [`DEFAULT_SUBSCRIBER_EMAIL_FOOTER_TEXT`] translated by
/// `translator`.
pub fn subscriber_email_footer(
    custom_footer: Option<&str>,
    translator: &ServerTranslator,
) -> String {
    match custom_footer.filter(|text| !text.trim().is_empty()) {
        Some(custom) => custom.to_owned(),
        None => translator.translate_text(DEFAULT_SUBSCRIBER_EMAIL_FOOTER_TEXT),
    }
}

/// The names OneUptime gives the states and the severities of a new project
/// (`DefaultStatusNames.ts`). Each reader has them in their own language; a name the project
/// gave reads as written. A name is one of OneUptime's only in its own list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultNames {
    /// Also of alerts and of episodes.
    IncidentStates,
    IncidentSeverities,
    AlertSeverities,
    MaintenanceStates,
}

impl DefaultNames {
    const fn names(self) -> &'static [&'static str] {
        match self {
            Self::IncidentStates => &["Identified", "Acknowledged", "Resolved"],
            Self::IncidentSeverities => &["Critical Incident", "Major Incident", "Minor Incident"],
            Self::AlertSeverities => &["High", "Low"],
            Self::MaintenanceStates => &["Scheduled", "Ongoing", "Ended", "Completed"],
        }
    }

    /// `name` where it stands on its own: in the details of a message.
    pub fn in_language(self, name: &str, translator: &ServerTranslator) -> String {
        if self.names().contains(&name.trim()) {
            translator.translate_text(name.trim())
        } else {
            name.to_owned()
        }
    }

    /// `name` in a subject or a sentence: with a capital first letter.
    pub fn in_sentence(self, name: &str, translator: &ServerTranslator) -> String {
        let name = self.in_language(name.trim(), translator);
        let mut letters = name.chars();
        match letters.next() {
            Some(first) => first.to_uppercase().chain(letters).collect(),
            None => name,
        }
    }
}

/// The condition that `state`, a row of `"IncidentState"`, is one of what is over: the state that is
/// marked as resolved, or one of the project's own that comes after it.
pub fn is_over_condition(state: &str) -> String {
    format!(
        r#"COALESCE({state}."isResolvedState" OR {state}."order" >= (
               SELECT MIN(resolved."order") FROM "IncidentState" resolved
               WHERE resolved."projectId" = {state}."projectId" AND resolved."isResolvedState"
                 AND resolved."deletedAt" IS NULL), FALSE)"#
    )
}

/// What stands above an email that tells of an incident's state: "Incident on Checkout is
/// Resolved".
pub fn state_heading(
    affected: &ResourcesInWords,
    state: &str,
    translator: &ServerTranslator,
) -> String {
    if affected.is_empty() {
        translator.translate_template("Incident is {{state}}", &[("state", state)])
    } else {
        translator.translate_template(
            "Incident on {{resources}} is {{state}}",
            &[("resources", &affected.text), ("state", state)],
        )
    }
}

/// The emails a status page sends its subscribers. An episode's are those of an incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriberEmail {
    IncidentCreated,
    IncidentNote,
    IncidentNoteUpdated,
    IncidentState,
    Postmortem,
    /// That it is planned, and each reminder of it.
    Maintenance,
    MaintenanceNote,
    MaintenanceNoteUpdated,
    MaintenanceState,
    Announcement,
    AnnouncementUpdated,
}

impl SubscriberEmail {
    /// The subject of the email about something called `title`. `new_state` is the state it
    /// changed to, when the email tells of that: a state change, or a note posted with one.
    ///
    /// OneUptime's own email and a page's template that has no subject word some of them
    /// differently, as they always did: filters and help desks go by them.
    pub fn subject(
        self,
        title: &str,
        new_state: Option<&str>,
        is_page_template: bool,
        translator: &ServerTranslator,
    ) -> String {
        let (names, own, page_template) = match (self, new_state) {
            (Self::IncidentCreated, _) => (None, "[Incident] {{title}}", None),
            (Self::IncidentState, _) | (Self::IncidentNote, Some(_)) => (
                Some(DefaultNames::IncidentStates),
                "[{{state}} Incident] {{title}}",
                Some("[Incident {{state}}] {{title}}"),
            ),
            (Self::IncidentNote, None) => (
                None,
                "[Update Incident] {{title}}",
                Some("[Incident Update] {{title}}"),
            ),
            (Self::IncidentNoteUpdated, _) => (None, "[Incident Note Updated] {{title}}", None),
            (Self::Postmortem, _) => (None, "[Postmortem] {{title}}", None),
            (Self::Maintenance, _) => (None, "[Scheduled Maintenance] {{title}}", None),
            (Self::MaintenanceState, _) | (Self::MaintenanceNote, Some(_)) => (
                Some(DefaultNames::MaintenanceStates),
                "[{{state}} Scheduled Maintenance] {{title}}",
                Some("[Scheduled Maintenance {{state}}] {{title}}"),
            ),
            (Self::MaintenanceNote, None) => (
                None,
                "[Update Scheduled Maintenance] {{title}}",
                Some("[Scheduled Maintenance Update] {{title}}"),
            ),
            (Self::MaintenanceNoteUpdated, _) => {
                (None, "[Scheduled Maintenance Note Updated] {{title}}", None)
            }
            (Self::Announcement, _) => (None, "[Announcement] {{title}}", None),
            (Self::AnnouncementUpdated, _) => (None, "[Announcement Updated] {{title}}", None),
        };
        let subject = page_template.filter(|_| is_page_template).unwrap_or(own);
        let state = names.map(|names| names.in_sentence(new_state.unwrap_or_default(), translator));
        let state = state.unwrap_or_default();
        translator.translate_template(subject, &[("state", &state), ("title", title)])
    }
}

/// A resource of a status page that lists one of the monitors something is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AffectedResource {
    pub id: Uuid,
    name: String,
    /// The name of its group on the page, when it is in one.
    group: Option<String>,
    place: Place,
}

/// Where a page shows a resource: the orders of the groups it is in, the outermost first, its
/// group, its own order in it, and what tells two of one order apart.
type Place = (Vec<i32>, Option<Uuid>, i32, Uuid);

/// A row of [`AFFECTED_RESOURCES`].
type ResourceRow = (
    Uuid,
    Uuid,
    String,
    Option<Uuid>,
    Option<String>,
    Vec<i32>,
    i32,
);

/// The resources that list a monitor, alone or in a monitor group, each with its group. A group
/// that lies in itself is reached from no outermost one, and only has no place.
const AFFECTED_RESOURCES: &str = r#"WITH RECURSIVE listed AS (
        SELECT r."_id", r."statusPageId", r."statusPageGroupId", r."displayName", r."order"
        FROM "StatusPageResource" r
        WHERE r."projectId" = $1
          AND r."deletedAt" IS NULL
          AND (r."monitorId" = ANY($2::uuid[])
               OR r."monitorGroupId" IN (
                   SELECT mgr."monitorGroupId" FROM "MonitorGroupResource" mgr
                   WHERE mgr."monitorId" = ANY($2::uuid[]) AND mgr."deletedAt" IS NULL))
    ), placed AS (
        SELECT g."_id", ARRAY[g."order"] AS "place"
        FROM "StatusPageGroup" g
        WHERE g."deletedAt" IS NULL
          AND g."statusPageId" IN (
              SELECT "statusPageId" FROM listed WHERE "statusPageGroupId" IS NOT NULL)
          AND NOT EXISTS (
              SELECT 1 FROM "StatusPageGroup" around
              WHERE around."_id" = g."parentStatusPageGroupId" AND around."deletedAt" IS NULL)
        UNION ALL
        SELECT g."_id", placed."place" || g."order"
        FROM placed
        JOIN "StatusPageGroup" g
          ON g."parentStatusPageGroupId" = placed."_id" AND g."deletedAt" IS NULL
    )
    SELECT listed."statusPageId", listed."_id", listed."displayName", g."_id", g."name",
           COALESCE(placed."place", '{}'), listed."order"
    FROM listed
    LEFT JOIN "StatusPageGroup" g
      ON g."_id" = listed."statusPageGroupId" AND g."deletedAt" IS NULL
    LEFT JOIN placed ON placed."_id" = g."_id""#;

/// The resources of the project's status pages that list one of `monitors`, by page, in the
/// order each page shows them.
///
/// # Errors
///
/// When they cannot be read.
pub async fn affected_resources(
    pool: &PgPool,
    project_id: Uuid,
    monitors: &[Uuid],
) -> Result<HashMap<Uuid, Vec<AffectedResource>>, sqlx::Error> {
    let mut by_page: HashMap<Uuid, Vec<AffectedResource>> = HashMap::new();
    if monitors.is_empty() {
        return Ok(by_page);
    }
    let rows: Vec<ResourceRow> = sqlx::query_as(AFFECTED_RESOURCES)
        .bind(project_id)
        .bind(monitors)
        .fetch_all(pool)
        .await?;
    for (page_id, id, name, group_id, group, groups, order) in rows {
        by_page.entry(page_id).or_default().push(AffectedResource {
            id,
            name,
            group: group.filter(|group| !group.is_empty()),
            place: (groups, group_id, order, id),
        });
    }
    for resources in by_page.values_mut() {
        sort_as_shown(resources);
    }
    Ok(by_page)
}

/// Puts the resources of one page in the order it shows them, each once: what several incidents
/// affect together.
pub fn sort_as_shown(resources: &mut Vec<AffectedResource>) {
    resources.sort_by(|one, other| one.place.cmp(&other.place));
    resources.dedup_by_key(|resource| resource.id);
}

/// The names of the resources something affects on one page. When any of them is in a group:
/// "Core: API, Database; US: API; Website" as text, with a line for each part in an email's
/// HTML; else "API, Database" (`StatusPageResourceUtil.getResourcesGroupedByGroupName`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourcesInWords {
    pub text: String,
    pub html: String,
}

impl ResourcesInWords {
    pub fn of(resources: &[AffectedResource]) -> Self {
        let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
        let mut alone: Vec<&str> = Vec::new();
        let named = resources
            .iter()
            .filter(|resource| !resource.name.is_empty());
        for resource in named {
            let Some(group) = resource.group.as_deref() else {
                alone.push(&resource.name);
                continue;
            };
            match groups.iter_mut().find(|(name, _)| *name == group) {
                Some((_, names)) => names.push(&resource.name),
                None => groups.push((group, vec![&resource.name])),
            }
        }
        let written = |separator: &str, name: fn(&str) -> String| {
            let grouped = groups.iter().map(|(group, names)| {
                let names: Vec<String> = names.iter().map(|text| name(text)).collect();
                format!("{}: {}", name(group), names.join(", "))
            });
            let alone = alone.iter().map(|text| name(text));
            grouped.chain(alone).collect::<Vec<_>>().join(separator)
        };
        let (in_text, in_html) = if groups.is_empty() {
            (", ", ", ")
        } else {
            ("; ", "<br/>")
        };
        Self {
            text: written(in_text, str::to_owned),
            html: written(in_html, safe_html_escape),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// What `{{resourcesAffected}}` of a page's own template stands for.
    pub fn in_template(&self) -> MessageValue {
        MessageValue {
            html: self.html.clone(),
            ..MessageValue::of_words(&self.text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_i18n::SUPPORTED_LOCALES;

    const LISTS: [DefaultNames; 4] = [
        DefaultNames::IncidentStates,
        DefaultNames::IncidentSeverities,
        DefaultNames::AlertSeverities,
        DefaultNames::MaintenanceStates,
    ];

    #[test]
    fn oneuptime_s_own_names_are_in_every_language_and_a_project_s_are_as_written() {
        for language in SUPPORTED_LOCALES.iter().filter(|code| **code != "en") {
            let translator = ServerTranslator::for_reader(Some(language));
            for name in LISTS.iter().flat_map(|list| list.names()) {
                assert!(translator.has_translation(name), "{name} in {language}");
            }
        }
        let german = ServerTranslator::for_reader(Some("de"));
        let states = DefaultNames::IncidentStates;
        assert_eq!(states.in_language("Resolved", &german), "Behoben");
        assert_eq!(states.in_language(" Resolved ", &german), "Behoben");
        // The project's own names: one it changed, and one that is OneUptime's in another list.
        for name in [
            "Resolved by hand",
            "resolved",
            "Completed",
            "Critical Incident",
        ] {
            assert_eq!(states.in_language(name, &german), name);
        }
        assert_eq!(states.in_sentence("under repair", &german), "Under repair");
        assert_eq!(states.in_sentence("", &german), "");
    }

    fn resource(name: &str, group: Option<(&str, i32)>, order: i32) -> AffectedResource {
        let id = Uuid::new_v4();
        AffectedResource {
            id,
            name: name.to_owned(),
            group: group.map(|(name, _)| name.to_owned()),
            place: (
                group.map(|(_, order)| order).into_iter().collect(),
                None,
                order,
                id,
            ),
        }
    }

    #[test]
    fn resources_are_named_by_their_groups_in_the_order_of_the_page() {
        let shown = |mut resources: Vec<AffectedResource>| {
            sort_as_shown(&mut resources);
            let words = ResourcesInWords::of(&resources);
            (words.text, words.html)
        };
        let words = |text: &str, html: &str| (text.to_owned(), html.to_owned());

        assert_eq!(shown(Vec::new()), words("", ""));
        assert_eq!(
            shown(vec![
                resource("Website", None, 2),
                resource("API <EU>", None, 1)
            ]),
            words("API <EU>, Website", "API &lt;EU&gt;, Website")
        );
        // One group, and a resource outside any.
        let one_group = vec![
            resource("Website", None, 1),
            resource("Database", Some(("Core", 1)), 2),
            resource("API service", Some(("Core", 1)), 1),
        ];
        assert_eq!(
            shown(one_group),
            words(
                "Core: API service, Database; Website",
                "Core: API service, Database<br/>Website"
            )
        );
        // Two groups with a resource of the same name.
        let two_groups = vec![
            resource("API", Some(("US & CA", 2)), 1),
            resource("API", Some(("EU", 1)), 1),
        ];
        assert_eq!(
            shown(two_groups),
            words("EU: API; US & CA: API", "EU: API<br/>US &amp; CA: API")
        );
        // One that has no name is not named.
        assert_eq!(
            shown(vec![resource("", None, 1), resource("API", None, 2)]),
            words("API", "API")
        );
        // What two incidents affect together is named once.
        let api = resource("API", None, 1);
        assert_eq!(shown(vec![api.clone(), api]), words("API", "API"));
    }
}
