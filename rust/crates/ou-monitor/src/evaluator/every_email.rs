//! A criteria of an Incoming Email monitor that opens an incident, or an alert, for every email
//! (`IncomingEmailOpenForEveryEmail`). What an email opens carries the email's fingerprint, so:
//!
//! - the same email, delivered again, opens nothing but what it did not open the first time;
//! - a reply is added as a private note to what its thread opened while that is open, and opens
//!   its own once all of it is resolved;
//! - an automatic reply, such as an out-of-office message, opens nothing;
//! - a mail loop opens no more than [`MAX_OPENED_FROM_EMAILS_PER_HOUR`].

use super::opening::{OpeningPass, ToOpen};
use super::*;
use crate::email_threads::{
    answered_message_ids, email_fingerprint, is_automatic_reply, message_id, reply_note,
};
use crate::records::{EmailRecord, EmailRecords, MessageKey, SeriesToOpen};
use serde::{Deserialize, Serialize};

/// The most incidents, and apart from them alerts, that a monitor opens from emails in an hour.
const MAX_OPENED_FROM_EMAILS_PER_HOUR: i64 = 20;

/// Where what a reply was added to is remembered.
pub const REPLY_MEMORY_NAMESPACE: &str = "incoming-email-reply-notes";

/// How long that is remembered.
const REPLY_MEMORY_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// What a reply was added to, as Node remembers it: a reply opened nothing that carries its
/// fingerprint.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RememberedReply {
    incident_ids: Vec<Uuid>,
    alert_ids: Vec<Uuid>,
}

impl RememberedReply {
    fn ids(&self, kind: RecordKind) -> &[Uuid] {
        match kind {
            RecordKind::Incident => &self.incident_ids,
            RecordKind::Alert => &self.alert_ids,
        }
    }
}

impl PgMonitorEvaluator {
    /// Opens what the criteria, met for the root cause beside it, opens for the email that is
    /// judged, or adds the email to what its thread opened. The evaluation says why when it opens
    /// nothing.
    pub(super) async fn open_for_every_email(
        &self,
        judged: &Judged<'_>,
        (criteria, root_cause): (&Map<String, Value>, &str),
        pass: &OpeningPass<'_>,
        summary: &mut MonitorEvaluationSummary,
        evaluation: &mut Evaluation,
    ) -> Result<(), EvaluationError> {
        let all_kinds = [RecordKind::Incident, RecordKind::Alert];
        let opens = |kind: &RecordKind| truthy(criteria.get(kind.creates_key()));
        let kinds: Vec<RecordKind> = all_kinds.into_iter().filter(opens).collect();
        if kinds.is_empty() {
            return Ok(());
        }
        let (project_id, monitor_id) = (judged.monitor.project_id, judged.monitor_id);
        let skipped = |kind: RecordKind, message: String| {
            let title = format!("{} creation skipped", kind.table());
            email_event(kind, None, title, message, judged.now)
        };
        let no_headers = Map::new();
        let headers = judged.check.get("emailHeaders").and_then(Value::as_object);
        let headers = headers.unwrap_or(&no_headers);

        if is_automatic_reply(headers) {
            let skip = |kind: RecordKind| {
                skipped(kind, format!("This email is an automatic reply, such as an out-of-office message, so it opened no {}.", kind.noun()))
            };
            summary.events.extend(kinds.into_iter().map(skip));
            return Ok(());
        }

        // An email without a Message-ID cannot be told from a second delivery of itself, nor
        // answered: it opens its own.
        let own_id = message_id(headers);
        let fingerprint = match own_id {
            Some(id) => email_fingerprint(id),
            None => {
                let judged_again = self.records.message().map(MessageKey::in_letters);
                let own = judged_again.unwrap_or_else(|| Uuid::new_v4().to_string());
                email_fingerprint(&format!("no-message-id:{own}"))
            }
        };
        let answered = answered_message_ids(headers).into_iter();
        let mut fingerprints = vec![fingerprint.clone()];
        fingerprints.extend(answered.map(email_fingerprint));

        let mut thread = Vec::new();
        for kind in all_kinds {
            let opened = EmailRecords::OpenedBy(&fingerprints);
            let read = self
                .records
                .email_records(kind, project_id, monitor_id, opened);
            thread.extend(read.await?);
        }
        let of_this_email =
            |record: &&EmailRecord| record.fingerprint.as_ref() == Some(&fingerprint);

        // What it opens of its own has an id that comes of the email, so when it is judged again
        // only what is missing is opened.
        let email = MessageKey::of(&monitor_id.to_string(), &fingerprint);
        let evaluator = self.of_message(Some(email.clone()));
        let to_open: Vec<ToOpen<'_>> = kinds
            .iter()
            .map(|kind| ToOpen {
                kind: *kind,
                criteria,
                root_cause,
                series: vec![SeriesToOpen::new(Some(&fingerprint), None, None, "")],
            })
            .collect();
        let mut planned = evaluator.plan_records(judged, pass, &to_open).await;
        let mut is_known = thread.iter().any(|record| of_this_email(&record));
        let mut opened_before = Vec::new();
        for (one, records) in &mut planned {
            let all = records.len();
            let own = evaluator
                .records
                .take_out_opened(one.kind, monitor_id, records);
            let own = own.await?;
            is_known |= records.len() < all;
            // What Node or an earlier release opened for it has an id of another kind.
            let of_kind = |record: &EmailRecord| record.kind == one.kind;
            if own.is_empty() && thread.iter().filter(of_this_email).any(of_kind) {
                records.clear();
            }
            opened_before.extend(own.into_iter().map(|id| (one.kind, id)));
        }
        planned.retain(|(_, records)| !records.is_empty());

        if is_known && planned.is_empty() {
            let again = |record: &EmailRecord| {
                let (kind, noun) = (record.kind, record.kind.noun());
                let title = format!(
                    "{} already opened for this email: {}",
                    kind.table(),
                    record.title
                );
                let message =
                    format!("This email was delivered before and already opened this {noun}.");
                email_event(kind, Some(record.id), title, message, judged.now)
            };
            let opened = thread.iter().filter(of_this_email);
            summary.events.extend(opened.map(again));
            return Ok(());
        }

        let remembered = if is_known {
            Vec::new()
        } else {
            self.recall_replies(monitor_id, &fingerprints).await
        };
        if remembered.first().is_some_and(Option::is_some) {
            let skip = |kind: RecordKind| {
                skipped(kind, format!("This reply was delivered before and was already added as a note, so it opened no {}.", kind.noun()))
            };
            summary.events.extend(kinds.into_iter().map(skip));
            return Ok(());
        }
        // What the thread's replies were added to: a reply's own answer may name only the reply.
        for kind in all_kinds {
            let ids: Vec<Uuid> = remembered
                .iter()
                .flatten()
                .flat_map(|reply| reply.ids(kind))
                .copied()
                .filter(|id| {
                    !thread
                        .iter()
                        .any(|record| (record.kind, record.id) == (kind, *id))
                })
                .collect();
            if !ids.is_empty() {
                let added_to = EmailRecords::WithIds(&ids);
                let read = self
                    .records
                    .email_records(kind, project_id, monitor_id, added_to);
                thread.extend(read.await?);
            }
        }

        let answered = open_of_newest_email(&thread);
        if !is_known && !answered.is_empty() {
            let text = |name: &str| judged.check.get(name).and_then(Value::as_str);
            let note = reply_note(
                text("emailFrom").unwrap_or_default(),
                text("emailBody").unwrap_or_default(),
            );
            for record in &answered {
                let id = email.id_of(&["note", &record.id.to_string()]);
                self.records
                    .add_private_note(project_id, record, (id, &note), judged.now)
                    .await?;
            }
            if own_id.is_some() {
                self.remember_reply(monitor_id, &fingerprint, &answered)
                    .await;
            }
            let added = |record: &EmailRecord| {
                let (kind, noun) = (record.kind, record.kind.noun());
                let title = format!("Reply added to the {noun} as a note: {}", record.title);
                let message = format!("This email is a reply in the thread that opened this {noun}, so it was added to the {noun} as a private note instead of opening a new one.");
                email_event(kind, Some(record.id), title, message, judged.now)
            };
            summary.events.extend(answered.into_iter().map(added));
            return Ok(());
        }

        for (one, records) in &mut planned {
            let kind = one.kind;
            let opened = self
                .records
                .opened_by_emails_in_the_hour(kind, project_id, monitor_id, judged.now)
                .await?;
            if opened >= MAX_OPENED_FROM_EMAILS_PER_HOUR {
                summary.events.push(skipped(kind, format!("This monitor opened {MAX_OPENED_FROM_EMAILS_PER_HOUR} {}s from emails in the past hour, the most it opens in an hour, so this email opened none.", kind.noun())));
                records.clear();
            }
        }
        for (kind, id) in opened_before {
            evaluation.opened(kind).push(id);
        }
        // The evaluation's events do not say which email a record is about.
        let mut emails_of_records = HashMap::new();
        evaluator
            .open_planned(
                judged,
                pass.guard,
                &planned,
                summary,
                evaluation,
                &mut emails_of_records,
            )
            .await
    }

    /// What the replies with these fingerprints were added to, in their order; without the cache,
    /// nothing is remembered.
    async fn recall_replies(
        &self,
        monitor_id: Uuid,
        fingerprints: &[String],
    ) -> Vec<Option<RememberedReply>> {
        let Some(cache) = &self.cache else {
            return Vec::new();
        };
        let keys: Vec<String> = fingerprints
            .iter()
            .map(|fingerprint| reply_memory_key(monitor_id, fingerprint))
            .collect();
        match cache.get_many(&keys).await {
            Ok(kept) => kept
                .iter()
                .map(|reply| serde_json::from_str(reply.as_deref()?).ok())
                .collect(),
            Err(error) => {
                tracing::debug!(%monitor_id, %error, "could not read what email replies were added to");
                Vec::new()
            }
        }
    }

    /// Remembers what the reply with this fingerprint was added to. Best effort: without the
    /// cache, a second delivery of the reply opens its own once that is resolved.
    async fn remember_reply(&self, monitor_id: Uuid, fingerprint: &str, added_to: &[&EmailRecord]) {
        let Some(cache) = &self.cache else {
            return;
        };
        let ids = |kind: RecordKind| {
            let of_kind = added_to.iter().filter(|record| record.kind == kind);
            of_kind.map(|record| record.id).collect()
        };
        let reply = RememberedReply {
            incident_ids: ids(RecordKind::Incident),
            alert_ids: ids(RecordKind::Alert),
        };
        let key = reply_memory_key(monitor_id, fingerprint);
        let kept = json!(reply).to_string();
        if let Err(error) = cache.set(&key, kept, REPLY_MEMORY_TTL).await {
            tracing::debug!(%monitor_id, %error, "could not remember what an email reply was added to");
        }
    }
}

fn reply_memory_key(monitor_id: Uuid, fingerprint: &str) -> String {
    format!("{REPLY_MEMORY_NAMESPACE}-{monitor_id}:{fingerprint}")
}

/// What a reply is added to: the open records that the newest email of its thread with any opened.
fn open_of_newest_email(thread: &[EmailRecord]) -> Vec<&EmailRecord> {
    let open = || thread.iter().filter(|record| record.is_open);
    let newer =
        |newest: &'_ EmailRecord, record: &'_ EmailRecord| record.created_at > newest.created_at;
    let newest = open().reduce(|newest, record| {
        if newer(newest, record) {
            record
        } else {
            newest
        }
    });
    let of_newest = |record: &&EmailRecord| {
        newest.is_some_and(|newest| newest.fingerprint == record.fingerprint)
    };
    open().filter(of_newest).collect()
}

/// What the evaluation says of an email that opened nothing of `kind`, or of the `record` it is
/// about.
fn email_event(
    kind: RecordKind,
    record: Option<Uuid>,
    title: String,
    message: String,
    at: DateTime<Utc>,
) -> MonitorEvaluationEvent {
    let record = record.map(|id| id.to_string());
    let (event_type, related_incident_id, related_alert_id) = match kind {
        RecordKind::Incident => ("incident-skipped", record, None),
        RecordKind::Alert => ("alert-skipped", None, record),
    };
    MonitorEvaluationEvent {
        event_type: event_type.to_string(),
        title,
        message: Some(message),
        at: Some(at),
        related_status_id: None,
        related_incident_id,
        related_alert_id,
        series_fingerprint: None,
        not_evaluated_reason: None,
    }
}
