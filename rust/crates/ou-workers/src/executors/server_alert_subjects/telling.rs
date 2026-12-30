//! Telling master admins and the alert destinations what the server runs on stopped, or works again.

use super::planning::*;
use super::signals::*;
use super::wording::*;
use super::*;
use crate::executors::finding_alerts::{
    email_master_admins, link_see_why, FindingAlertsOut, ServerAlertChannel, ServerAlertCondition,
    ServerAlertSettings, HEALTH_OVERVIEW_PATH,
};
use crate::executors::server_alert_destinations::{
    outage_event_key, SubjectEventMessage, TellDestinations,
};
use crate::executors::told_by_email::{email_of_subject, is_told_by_email};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

/// What telling the server's own subjects did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectsTold {
    /// What was told of each subject told here, to keep.
    pub state: SubjectStates,
    /// It changed.
    pub has_state_changed: bool,
    /// The messages a channel took.
    pub messages_told: u64,
}

/// Tells master admins what the server runs on stopped, or works again
/// (`tellMasterAdmins`, its subjects' part): each message through each of
/// its channels in turn - each master admin's own email only when nothing
/// else took it, and not while a capacity email of the Workers' own speaks
/// for it - and answers the state to keep.
pub async fn tell_subjects(
    pool: &PgPool,
    signals: &SubjectSignals,
    stored: &SubjectStates,
    settings: &ServerAlertSettings,
    out: FindingAlertsOut<'_>,
    destinations: &mut TellDestinations<'_>,
    now: DateTime<Utc>,
) -> SubjectsTold {
    let plan = plan(signals, stored, settings, now);
    let mut state = plan.state;
    let mut has_state_changed = plan.has_state_changed;
    let mut messages_told = 0;

    for message in &plan.messages {
        let (title, body) = text(message, out.server_name, signals, now);
        let body = link_see_why(&body, out.health_url);
        let mut sent_through: Vec<ServerAlertChannel> = Vec::new();
        for channel in &message.channels {
            let took = match channel {
                ServerAlertChannel::Push => {
                    let tag = outage_event_key(message.subject);
                    let push = out.senders.push(&title, &body, HEALTH_OVERVIEW_PATH, &tag);
                    push.await
                }
                ServerAlertChannel::Sms => match settings.sms_number.as_deref() {
                    Some(number) => out.senders.sms(number, &body).await,
                    None => false,
                },
                ServerAlertChannel::Email => match settings.admin_notification_email.as_deref() {
                    Some(email) => out.senders.email(email, &title, &body).await,
                    None => false,
                },
                ServerAlertChannel::Destinations => {
                    destinations
                        .tell_subject(&SubjectEventMessage {
                            subject: message.subject,
                            is_working: message.condition == ServerAlertCondition::Working,
                            is_reminder: message.is_reminder,
                            since: message.since.as_deref(),
                            title: &title,
                            body: &body,
                        })
                        .await
                }
                ServerAlertChannel::MasterAdmins => {
                    // Each master admin's own email only when nothing else took it.
                    if !sent_through.is_empty() {
                        continue;
                    }
                    // A capacity email said it to them already: told. Not a
                    // reminder, which a capacity email says once.
                    if !message.is_reminder
                        && is_told_by_email(
                            pool,
                            &[email_of_subject(message.subject, signals)],
                            message.condition,
                            now,
                        )
                        .await
                    {
                        true
                    } else {
                        email_master_admins(pool, out.senders, &title, &body).await
                    }
                }
            };
            if took {
                sent_through.push(*channel);
            }
        }

        if sent_through.is_empty() && message.is_gone {
            tracing::warn!(
                "No alert destination could be told that {} is over, which was deleted or switched off. It is tried again within the hour.",
                message.subject.name()
            );
        } else if sent_through.is_empty() {
            // The only trace that an outage reached nobody.
            tracing::warn!(
                operator_notice = true,
                "Master admins could not be told that {} is {}: no channel took the message. It is tried again within the hour.",
                message.subject.name(),
                message.condition.name()
            );
        } else {
            messages_told += 1;
        }
        state = after_sending(&state, message, !sent_through.is_empty(), now);
        has_state_changed = true;
    }

    SubjectsTold {
        state,
        has_state_changed,
        messages_told,
    }
}
