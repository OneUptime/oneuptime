//! What a record's label, owner and on-call rules did to it, as its feed says it: Node's words
//! (`createRuleExecutedFeedItem` of each rule engine). A rule that matched and changed nothing
//! says nothing, and the record's channels are not told.

use crate::hooks::{write_feed_entry, FeedEntryWrite, FeedRecordKind};
use crate::rules::RuleRecordKind;
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{has_feed_item, INDIGO_500};
use ou_model_hooks::resource_rules::{executed_line, label_names, owner_outcome, OwnersAdded};
use sqlx::PgPool;
use uuid::Uuid;

pub(crate) const OWNER_RULE_EXECUTED: &str = "OwnerRuleExecuted";

/// Where a kind's feed is.
pub(crate) const fn feed_of(kind: RuleRecordKind) -> FeedRecordKind {
    match kind {
        RuleRecordKind::Incident => FeedRecordKind::Incident,
        RuleRecordKind::Alert => FeedRecordKind::Alert,
        RuleRecordKind::IncidentEpisode => FeedRecordKind::IncidentEpisode,
        RuleRecordKind::AlertEpisode => FeedRecordKind::AlertEpisode,
        RuleRecordKind::ScheduledMaintenance => FeedRecordKind::ScheduledMaintenance,
    }
}

/// Why the rules of a record run again, as its feed says it after "The incident now matches it:"
/// (`IncidentRulesOnChange.describeChange`); `None` for any other change.
pub(crate) const fn changed_in_words(
    is_severity_changed: bool,
    is_labels_changed: bool,
) -> Option<&'static str> {
    match (is_severity_changed, is_labels_changed) {
        (true, true) => Some("its severity and labels changed"),
        (true, false) => Some("its severity changed"),
        (false, true) => Some("its labels changed"),
        (false, false) => None,
    }
}

/// What has a record's rules run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum RuleOccasion {
    /// Somebody runs a rule by hand.
    #[default]
    Asked,
    /// It was created. They run once more should the create go on after a step of it failed.
    Created,
    /// It changed: what about it ([`changed_in_words`]).
    Changed(&'static str),
}

/// The rules of one kind that matched a record, and the record.
#[derive(Debug, Clone)]
pub(crate) struct RulesThatRan {
    kind: RuleRecordKind,
    project_id: Uuid,
    record_id: Uuid,
    occasion: RuleOccasion,
    /// Their names, newest rule first as Node reads them.
    names: Vec<String>,
}

impl RulesThatRan {
    /// The rules `names`, oldest first as they are applied, on a record.
    pub(crate) fn new(
        kind: RuleRecordKind,
        (project_id, record_id): (Uuid, Uuid),
        occasion: RuleOccasion,
        names: Vec<String>,
    ) -> Self {
        let names = names.into_iter().rev().map(|name| {
            if name.is_empty() {
                "Unnamed Rule".to_string()
            } else {
                name
            }
        });
        Self {
            kind,
            project_id,
            record_id,
            occasion,
            names: names.collect(),
        }
    }

    /// What a record of the kind is called: as its rules are named, and in a sentence.
    const fn words(&self) -> (&'static str, &'static str) {
        match self.kind {
            RuleRecordKind::Incident => ("Incident", "incident"),
            RuleRecordKind::Alert => ("Alert", "alert"),
            RuleRecordKind::IncidentEpisode => ("Incident Episode", "episode"),
            RuleRecordKind::AlertEpisode => ("Alert Episode", "episode"),
            RuleRecordKind::ScheduledMaintenance => ("Scheduled Maintenance", "event"),
        }
    }

    /// An entry: "🛡️ **Incident Owner Rule executed:** **SRE**", why the rules ran again, and
    /// what they did.
    fn entry(&self, emoji: &str, rule_kind: &str, did: &MarkdownText) -> MarkdownText {
        let (kind, noun) = self.words();
        let line = executed_line(emoji, &format!("{kind} {rule_kind}"), &self.names);
        let them = if self.names.len() > 1 { "them" } else { "it" };
        let why = match self.occasion {
            RuleOccasion::Changed(what) => {
                format!("\n\nThe {noun} now matches {them}: {what}.")
            }
            RuleOccasion::Asked | RuleOccasion::Created => String::new(),
        };
        FeedMarkdown::template(
            &["", &format!("{why}\n\n"), ""],
            &[MarkdownArg::Markdown(&line), MarkdownArg::Markdown(did)],
        )
    }

    async fn write(
        &self,
        service: &PgService,
        event_type: &'static str,
        entry: Result<MarkdownText, DbError>,
    ) {
        let (project_id, record_id) = (self.project_id.to_string(), self.record_id.to_string());
        let markdown = match entry {
            Ok(entry) => entry.into_string(),
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %record_id,
                    %error,
                    "the feed could not be told what the rules did ({event_type})"
                );
                return;
            }
        };
        let entry = FeedEntryWrite {
            kind: feed_of(self.kind),
            project_id: &project_id,
            record_id: &record_id,
            event_type,
            markdown,
            more_info: None,
            display_color: Some(INDIGO_500.to_string()),
        };
        write_feed_entry(service, entry, &InteractionProps::root()).await;
    }
}

/// Names in a list, one a line.
fn listed(names: &[String], when_empty: Option<&str>) -> MarkdownText {
    let names: Vec<MarkdownArg<'_>> = names.iter().map(|name| MarkdownArg::Text(name)).collect();
    FeedMarkdown::bullet_list(&names, when_empty)
}

fn labels_entry(ran: &RulesThatRan, labels: &[String]) -> MarkdownText {
    let (_, noun) = ran.words();
    let plural = if labels.len() == 1 { "" } else { "s" };
    let opening = format!("Added the following label{plural} to the {noun}:\n");
    let list = listed(labels, Some("(no named labels)"));
    let did = FeedMarkdown::template(&[&opening, ""], &[MarkdownArg::Markdown(&list)]);
    ran.entry("🏷️", "Label Rule", &did)
}

/// Says in the record's feed that label rules put `labels` on it.
pub(crate) async fn tell_labels_added(
    pool: &PgPool,
    service: &PgService,
    ran: &RulesThatRan,
    labels: &[Uuid],
) {
    if labels.is_empty() {
        return;
    }
    let names = label_names(pool, labels).await;
    let entry = names.map(|names| labels_entry(ran, &names));
    ran.write(service, "LabelRuleExecuted", entry).await;
}

/// Where owners that owner rules added come from, beside the rules' own lists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OwnerSources {
    /// The record's resources whose owners the rules passed on: "monitors", "hosts".
    pub(crate) inherited: Vec<&'static str>,
    /// Some are teams of the person who created the record.
    pub(crate) has_creator_teams: bool,
}

/// What the feed says right after the owners added: why some of them were.
fn notes_on_owners(ran: &RulesThatRan, sources: &OwnerSources) -> MarkdownText {
    let (_, noun) = ran.words();
    let mut notes = String::new();
    if !sources.inherited.is_empty() {
        let resources = sources.inherited.join(", ");
        // An alert has one monitor.
        let resources = match ran.kind {
            RuleRecordKind::Alert => resources.replacen("monitors", "monitor", 1),
            _ => resources,
        };
        notes.push_str(&format!(
            "\n\n_Some owners were inherited from the {noun}'s {resources}._"
        ));
    }
    if sources.has_creator_teams {
        let did = match ran.kind {
            RuleRecordKind::Incident => "declared",
            _ => "created",
        };
        notes.push_str(&format!(
            "\n\n_Some teams were added because the person who {did} the {noun} is a member of \
             them._"
        ));
    }
    FeedMarkdown::template(&[&notes], &[])
}

/// Says in the record's feed that owner rules added `owners`, and whom they could not add.
pub(crate) async fn tell_owners_added(
    service: &PgService,
    ran: &RulesThatRan,
    owners: &OwnersAdded,
    sources: &OwnerSources,
) {
    if owners.is_empty() {
        return;
    }
    if owners.added() == 0 && ran.occasion == RuleOccasion::Created {
        // A create that goes on finds again whom the rules could not add, which it has said.
        let feed = feed_of(ran.kind).feed();
        let record_id = ran.record_id.to_string();
        let is_said = has_feed_item(service, feed, &record_id, OWNER_RULE_EXECUTED, None, |_| {
            true
        });
        if matches!(is_said.await, Ok(true)) {
            return;
        }
    }
    let (_, noun) = ran.words();
    let project_id = ran.project_id.to_string();
    let notes = notes_on_owners(ran, sources);
    let did = owner_outcome(service, &project_id, noun, owners, &notes).await;
    let entry = did.map(|did| ran.entry("🛡️", "Owner Rule", &did));
    ran.write(service, OWNER_RULE_EXECUTED, entry).await;
}

fn policies_entry(ran: &RulesThatRan, attached: &[String], observers: &[String]) -> MarkdownText {
    let (_, noun) = ran.words();
    let policies = |names: &[String]| {
        if names.len() == 1 {
            "policy"
        } else {
            "policies"
        }
    };
    let part = |opening: String, names: &[String], when_empty: Option<&str>| {
        let list = listed(names, when_empty);
        FeedMarkdown::template(&[&opening, ""], &[MarkdownArg::Markdown(&list)])
    };
    let mut did: Vec<MarkdownText> = Vec::new();
    if !attached.is_empty() || observers.is_empty() {
        let opening = format!(
            "Attached the following on-call {} to the {noun}:\n",
            policies(attached)
        );
        did.push(part(opening, attached, Some("(no named policies)")));
    }
    if !observers.is_empty() {
        let opening = format!(
            "Paging the following on-call {} as observers - kept informed, while the people \
             responding stay on the {noun}:\n",
            policies(observers)
        );
        did.push(part(opening, observers, None));
    }
    let did: Vec<MarkdownArg<'_>> = did.iter().map(MarkdownArg::Markdown).collect();
    ran.entry("📞", "On-Call Rule", &FeedMarkdown::join(&did, "\n\n"))
}

/// Says in the record's feed that on-call rules attached policies to it, and page others as
/// observers.
pub(crate) async fn tell_policies_paged(
    pool: &PgPool,
    service: &PgService,
    ran: &RulesThatRan,
    (attached, observers): (&[Uuid], &[Uuid]),
) {
    if attached.is_empty() && observers.is_empty() {
        return;
    }
    let entry = read_policies_entry(pool, ran, attached, observers).await;
    ran.write(service, "OnCallRuleExecuted", entry).await;
}

async fn read_policies_entry(
    pool: &PgPool,
    ran: &RulesThatRan,
    attached: &[Uuid],
    observers: &[Uuid],
) -> Result<MarkdownText, DbError> {
    let policies: Vec<Uuid> = attached.iter().chain(observers).copied().collect();
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "OnCallDutyPolicy" WHERE "_id" = ANY($1) AND "name" <> ''"#,
    )
    .bind(&policies)
    .fetch_all(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?;
    let names_of = |ids: &[Uuid]| -> Vec<String> {
        ids.iter()
            .filter_map(|id| rows.iter().find(|(policy, _)| policy == id))
            .map(|(_, name)| name.clone())
            .collect()
    };
    Ok(policies_entry(
        ran,
        &names_of(attached),
        &names_of(observers),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ran(kind: RuleRecordKind, names: &[&str]) -> RulesThatRan {
        let names = names.iter().map(ToString::to_string).collect();
        let record = (Uuid::nil(), Uuid::nil());
        RulesThatRan::new(kind, record, RuleOccasion::Asked, names)
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn label_rules_name_the_labels_they_added() {
        assert_eq!(
            labels_entry(
                &ran(RuleRecordKind::Incident, &["Label incident"]),
                &names(&["L"])
            )
            .as_str(),
            "🏷️ **Incident Label Rule executed:** **Label incident**\n\n\
             Added the following label to the incident:\n- L"
        );
        assert_eq!(
            labels_entry(
                &ran(RuleRecordKind::ScheduledMaintenance, &["Old *one*", ""]),
                &names(&["EU", "Prod"])
            )
            .as_str(),
            "🏷️ **Scheduled Maintenance Label Rules executed:** **Unnamed Rule**, \
             **Old \\*one\\***\n\nAdded the following labels to the event:\n- EU\n- Prod"
        );
        assert_eq!(
            labels_entry(&ran(RuleRecordKind::AlertEpisode, &["A"]), &[]).as_str(),
            "🏷️ **Alert Episode Label Rule executed:** **A**\n\n\
             Added the following labels to the episode:\n- (no named labels)"
        );
    }

    #[test]
    fn owner_rules_say_where_owners_come_from() {
        let incident = ran(RuleRecordKind::Incident, &["SRE"]);
        let nothing = OwnerSources::default();
        assert_eq!(notes_on_owners(&incident, &nothing).as_str(), "");
        let sources = OwnerSources {
            inherited: vec!["monitors", "Kubernetes clusters"],
            has_creator_teams: true,
        };
        assert_eq!(
            notes_on_owners(&incident, &sources).as_str(),
            "\n\n_Some owners were inherited from the incident's monitors, Kubernetes clusters._\
             \n\n_Some teams were added because the person who declared the incident is a member of \
             them._"
        );
        assert_eq!(
            notes_on_owners(&ran(RuleRecordKind::Alert, &["SRE"]), &sources).as_str(),
            "\n\n_Some owners were inherited from the alert's monitor, Kubernetes clusters._\
             \n\n_Some teams were added because the person who created the alert is a member of \
             them._"
        );
    }

    #[test]
    fn on_call_rules_tell_responders_from_observers() {
        let mut two = ran(RuleRecordKind::Incident, &["Sev 1", "Oversight"]);
        assert_eq!(
            policies_entry(&two, &names(&["Pol"]), &names(&["Leads", "Press"])).as_str(),
            "📞 **Incident On-Call Rules executed:** **Oversight**, **Sev 1**\n\n\
             Attached the following on-call policy to the incident:\n- Pol\n\n\
             Paging the following on-call policies as observers - kept informed, while the people \
             responding stay on the incident:\n- Leads\n- Press"
        );
        two.occasion = RuleOccasion::Changed(changed_in_words(true, false).unwrap_or_default());
        assert_eq!(
            policies_entry(&two, &[], &names(&["Leads"])).as_str(),
            "📞 **Incident On-Call Rules executed:** **Oversight**, **Sev 1**\n\n\
             The incident now matches them: its severity changed.\n\n\
             Paging the following on-call policy as observers - kept informed, while the people \
             responding stay on the incident:\n- Leads"
        );
        let mut one = ran(RuleRecordKind::IncidentEpisode, &["Any"]);
        assert_eq!(
            policies_entry(&one, &[], &[]).as_str(),
            "📞 **Incident Episode On-Call Rule executed:** **Any**\n\n\
             Attached the following on-call policies to the episode:\n- (no named policies)"
        );
        one.occasion = RuleOccasion::Changed(changed_in_words(true, true).unwrap_or_default());
        assert!(policies_entry(&one, &[], &[])
            .as_str()
            .contains("\n\nThe episode now matches it: its severity and labels changed.\n\n"));
    }
}
