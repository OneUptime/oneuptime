//! A page as an email: its subject, the line an inbox shows beside it, and what its template is
//! filled with (`UserNotificationRuleService.generateEmailTemplateForIncidentCreated` and its
//! like, `Utils/Mail/EpisodeMemberEmailList.ts`).

use super::{PageLinks, PageWords};
use crate::policy_runs::execute_pending::PendingRecordKind;
use ou_config::escape::escape_html;
use ou_i18n::{is_rtl_language, ServerTranslator, DEFAULT_LANGUAGE};
use ou_markdown::{convert_to_plain_text, render_email_markdown};
use ou_notifications::email_color::template_variables;
use ou_notifications::email_preheader;
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{Map, Value};

/// What the email of a page tells of its record besides the words of every page.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EmailRecord<'a> {
    /// Markdown, or nothing.
    pub(crate) description: &'a str,
    /// Markdown, or nothing.
    pub(crate) root_cause: &'a str,
    pub(crate) severity_color: &'a str,
    /// What its state is called, in the page's language where the name is OneUptime's own.
    pub(crate) state: &'a str,
    pub(crate) state_color: &'a str,
    /// The names of all that it affects, or nothing. `None` when they could not be read.
    pub(crate) resources: Option<&'a str>,
    /// The incidents or alerts of an episode, as many as an email lists.
    pub(crate) members: &'a [EpisodeMember],
    /// How many incidents or alerts an episode has.
    pub(crate) member_count: usize,
}

/// An incident or an alert of an episode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EpisodeMember {
    /// "INC-42", or "#42" where the project has no prefix.
    pub(crate) number: String,
    pub(crate) title: String,
    /// Its title is for its owners only: the list says that it is private instead.
    pub(crate) is_private: bool,
    /// The record in the Dashboard.
    pub(crate) link: String,
    /// The names of the monitors it came from.
    pub(crate) monitors: String,
}

/// What a kind's template calls the record: "incidentEpisode" in "incidentEpisodeTitle",
/// "episode" in "episodeNumber", and "IncidentEpisode" in "acknowledgeIncidentEpisodeLink".
const fn names_in_template(kind: PendingRecordKind) -> (&'static str, &'static str, &'static str) {
    match kind {
        PendingRecordKind::Incident => ("incident", "incident", "Incident"),
        PendingRecordKind::Alert => ("alert", "alert", "Alert"),
        PendingRecordKind::IncidentEpisode => ("incidentEpisode", "episode", "IncidentEpisode"),
        PendingRecordKind::AlertEpisode => ("alertEpisode", "episode", "AlertEpisode"),
    }
}

impl PageWords<'_> {
    /// Its email: the same facts in the same order for every kind of record, in the language of
    /// the page.
    pub(crate) fn email(&self, record: &EmailRecord<'_>, links: &PageLinks<'_>) -> EmailEnvelope {
        let t = self.translator;
        let (name, short_name, capitalized) = names_in_template(self.kind);
        let resources = match record.resources.map(str::trim) {
            Some("") => t.translate_text("No resources identified"),
            resources => resources.unwrap_or_default().to_string(),
        };
        let root_cause = match record.root_cause.trim() {
            "" => self.say("No root cause identified for this {kind}", &[]),
            _ => record.root_cause.to_string(),
        };
        let subject = self.email_subject();
        let again = self.again_line();
        let asked_for = self.asked_for_line().filter(|_| again.is_none());
        let open = self.open_line();
        let first_line = again
            .as_deref()
            .or(asked_for.as_deref())
            .or(open.as_deref());
        let preheader = email_preheader::build([
            first_line,
            Some(self.severity),
            Some(record.state),
            Some(&resources),
            Some(&convert_to_plain_text(record.root_cause)),
        ]);

        let mut vars: Vec<(String, String)> = vec![
            ("subject".to_string(), subject.clone()),
            ("preheader".to_string(), preheader),
            ("projectName".to_string(), self.project.to_string()),
            (format!("{short_name}Number"), self.number.to_string()),
            (format!("{name}Title"), self.title.to_string()),
            (format!("{name}Severity"), self.severity.to_string()),
            ("currentState".to_string(), record.state.to_string()),
            ("resourcesAffected".to_string(), resources),
            ("rootCause".to_string(), render_email_markdown(&root_cause)),
            (
                format!("{name}Description"),
                render_email_markdown(record.description),
            ),
            (format!("{name}ViewLink"), links.view.to_string()),
            (
                format!("acknowledge{capitalized}Link"),
                links.acknowledge.to_string(),
            ),
        ];
        vars.extend(template_variables(
            &format!("{name}Severity"),
            Some(record.severity_color),
        ));
        vars.extend(template_variables("currentState", Some(record.state_color)));
        if let Some(again) = again {
            vars.push(("pageAgainInfo".to_string(), again));
        }
        vars.extend(open.map(|line| ("openSinceInfo".to_string(), line)));
        if let Some(open) = self.open_since.filter(|open| !open.is_new()) {
            vars.push(("openSince".to_string(), open.time(t.language())));
        }
        if let (Some(line), Some(asked)) = (asked_for, self.asked_for) {
            vars.push(("personPageInfo".to_string(), line));
            let message = asked.message_line(t);
            vars.extend(message.map(|line| ("personPageMessage".to_string(), line)));
        }
        if self.is_observer {
            vars.push(("observerPageInfo".to_string(), self.observer_notice()));
            vars.push(("observerPageWhy".to_string(), self.say("You are receiving this email because you are paged as an observer: to keep you informed about this {kind} while the people responding stay on it.", &[])));
        } else {
            vars.push(("passOnLink".to_string(), links.escalate.to_string()));
        }
        let members = match self.kind {
            PendingRecordKind::IncidentEpisode => Some("incidents"),
            PendingRecordKind::AlertEpisode => Some("alerts"),
            PendingRecordKind::Incident | PendingRecordKind::Alert => None,
        };
        if let Some(members) = members {
            let list = member_list(self.kind, record.members, t);
            vars.push((format!("{members}List"), list));
            vars.push((format!("{members}Count"), record.member_count.to_string()));
        }

        let language = t.language();
        EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some(format!("Acknowledge{capitalized}.hbs")),
            vars: vars
                .into_iter()
                .map(|(name, value)| (name, Value::String(value)))
                .collect::<Map<_, _>>(),
            language: (language != DEFAULT_LANGUAGE).then(|| language.to_string()),
            ..EmailEnvelope::default()
        }
    }
}

/// How wide a row's link is: "View →" has 52 pixels, and a longer word takes the width of its
/// characters more, so that it never breaks.
fn view_width(view: &str) -> usize {
    52 + view.chars().count().saturating_sub(6) * 9
}

/// The incidents or alerts of an episode in one box, a row each: its number, its title, the
/// monitors it came from and a link. Nothing without any.
fn member_list(
    kind: PendingRecordKind,
    members: &[EpisodeMember],
    translator: ServerTranslator,
) -> String {
    if members.is_empty() {
        return String::new();
    }
    let rows: Vec<String> = members
        .iter()
        .enumerate()
        .map(|(index, member)| member_row(kind, member, index > 0, translator))
        .collect();
    format!(
        r#"<table role="presentation" cellpadding="0" cellspacing="0" width="100%" style="width: 100%; table-layout: fixed; background-color: #f8fafc; border-radius: 12px; border: 1px solid #e2e8f0; margin: 8px 0 16px 0; font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif;">
<tbody>
{}
</tbody>
</table>"#,
        rows.join("\n")
    )
}

fn member_row(
    kind: PendingRecordKind,
    member: &EpisodeMember,
    follows_another: bool,
    translator: ServerTranslator,
) -> String {
    let is_incident = kind == PendingRecordKind::IncidentEpisode;
    let (badge, badge_text) = if is_incident {
        ("#fee2e2", "#991b1b")
    } else {
        ("#f1f5f9", "#111111")
    };
    // Between two rows, so that the last one's does not double the line of the box.
    let divider = if follows_another {
        " border-top: 1px solid #e2e8f0;"
    } else {
        ""
    };
    let (start, end) = if is_rtl_language(translator.language()) {
        ("right", "left")
    } else {
        ("left", "right")
    };
    let title = match member.title.trim() {
        _ if member.is_private => translator.translate_text(if is_incident {
            "Private incident"
        } else {
            "Private alert"
        }),
        "" => translator.translate_text(if is_incident {
            "Untitled Incident"
        } else {
            "Untitled Alert"
        }),
        title => title.to_string(),
    };
    let monitors = match member.monitors.trim() {
        "" => String::new(),
        names => format!(
            r#"
<span style="display: block; color: #64748b; font-size: 13px; line-height: 20px; margin-top: 6px;">{}</span>"#,
            escape_html(
                &translator
                    .translate_template("Monitor: {{monitorName}}", &[("monitorName", names)])
            )
        ),
    };
    let view = translator.translate_text("View →");
    format!(
        r#"<tr>
<td style="padding: 16px 20px;{divider} overflow-wrap: anywhere; word-break: break-word;">
<table role="presentation" cellpadding="0" cellspacing="0" width="100%" style="width: 100%; table-layout: fixed;">
<tr>
<td style="vertical-align: middle;">
<span style="display: inline-block; background-color: {badge}; color: {badge_text}; font-size: 12px; font-weight: 600; padding: 2px 8px; border-radius: 4px; margin-{end}: 8px;">{number}</span>
<a href="{link}" style="color: #111111; font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif; font-size: 15px; line-height: 24px; font-weight: 600; text-decoration: underline; text-underline-offset: 3px;">{title}</a>{monitors}
</td>
<td width="{width}" style="text-align: {end}; vertical-align: middle; padding-{start}: 8px;">
<a href="{link}" style="color: #111111; font-size: 13px; line-height: 20px; text-decoration: underline;">{view}</a>
</td>
</tr>
</table>
</td>
</tr>"#,
        number = escape_html(&member.number),
        link = escape_html(&member.link),
        title = escape_html(&title),
        width = view_width(&view),
        view = escape_html(&view),
    )
}
