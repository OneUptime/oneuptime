//! A page that none of its person's notification rules is for: what the log says became of it
//! (`OnCallPageLine.ts`), and the emails to those who can change that, the owners of the policy
//! and the person (`OnCallNotificationAlertingService`).

use super::{
    DispatchChannel, LiveNotificationDispatcher, LoadedPageRow, RuleScope, PAGE_RULE_TYPES,
};
use crate::on_their_way;
use crate::paging_feed::text::{STEP_ERROR, STEP_NOTIFICATION_SENT, STEP_SKIPPED};
use ou_cache::{AtomicCacheBackend, LocalCacheBackend};
use ou_config::escape::escape_html;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::rules::UserOnCallPageStatus;
use serde_json::{json, Map};
use std::sync::LazyLock;
use std::time::Duration;
use uuid::Uuid;

/// What the log says when the project wants people paged by their own rules alone
/// (`NO_NOTIFICATION_RULES_STATUS_MESSAGE`).
const NO_RULES_MESSAGE: &str = "No notification rules found for this user. User should add the rules in User Settings > How to Reach Me.";

/// For how long nobody is told the same again.
const TOLD_AGAIN_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Whom this server told, for when there is no cache that all servers share, or it does not
/// answer.
static TOLD_HERE: LazyLock<LocalCacheBackend> = LazyLock::new(|| LocalCacheBackend::new(10_000));

/// Where a page went that none of its person's rules is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Fallback {
    /// To the methods they verified, on these channels.
    To(Vec<&'static str>),
    /// Nowhere: the project does not fall back on people's methods.
    SwitchedOff,
    /// Nowhere: they verified no method.
    NoMethod,
}

/// A page that none of its person's rules is for, or that they chose not to get.
#[derive(Debug, Clone)]
struct PageWithoutRule {
    project_id: Uuid,
    user_id: Uuid,
    policy_id: Option<Uuid>,
    is_test_page: bool,
    /// What the rule they lack is for: "alert episode".
    noun: &'static str,
    /// What opens "How to Reach Me" on the tab of such rules (`OnCallRuleKind`).
    tab: &'static str,
    severity: String,
}

impl PageWithoutRule {
    /// A `page` of a record of `severity`, which a rule of `rule_type` would be for.
    fn new(page: &LoadedPageRow, rule_type: Option<&&str>, severity: Option<String>) -> Self {
        let kind = PAGE_RULE_TYPES
            .iter()
            .position(|known| rule_type == Some(known));
        let (noun, tab) = match kind {
            Some(1) => ("incident episode", "?type=incident-episodes"),
            Some(2) => ("alert", "?type=alerts"),
            Some(3) => ("alert episode", "?type=alert-episodes"),
            _ => ("incident", ""),
        };
        Self {
            project_id: page.project_id,
            user_id: page.user_id,
            policy_id: page.policy_id,
            is_test_page: page.is_test_page,
            noun,
            tab,
            severity: severity
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| "this severity".to_string()),
        }
    }

    /// What the log says of somebody who chose not to be paged
    /// (`getOnCallOptedOutStatusMessage`).
    fn opted_out_message(&self) -> String {
        format!(
            "You have opted out of notifications for {} {}s.",
            self.severity, self.noun
        )
    }

    /// What the log says of a page that went by the fallback
    /// (`getOnCallFallbackNotifiedStatusMessage`).
    fn fallback_message(&self, channels: &[&str]) -> String {
        format!(
            "No notification rule configured for {}; notified via fallback ({}).",
            self.severity,
            channels.join(", ")
        )
    }

    /// Logs that `whom` could not be told of it.
    fn not_told(&self, whom: &str, error: &sqlx::Error) {
        tracing::error!(
            project_id = %self.project_id,
            user_id = %self.user_id,
            whom,
            %error,
            "Could not tell that somebody was paged without a notification rule"
        );
    }

    fn told_key(&self, whom: &str) -> String {
        format!(
            "on-call-page-without-rule:{whom}:{}:{}:{}",
            self.project_id, self.user_id, self.noun
        )
    }
}

/// What the log says of `person`, who has no method to fall back on
/// (`getOnCallNoVerifiedMethodStatusMessage`).
fn no_method_message(person: Option<&str>) -> String {
    format!(
        "{} has no verified notification method, so this page could not be delivered. Ask them to add one in User Settings > Notification Methods.",
        person.unwrap_or("This responder")
    )
}

impl DispatchChannel {
    /// Its name, where a sentence lists channels.
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Email => "Email",
            Self::Sms => "SMS",
            Self::Call => "Call",
            Self::Push => "Push",
            Self::WhatsApp => "WhatsApp",
            Self::Telegram => "Telegram",
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "Microsoft Teams",
            Self::Mattermost => "Mattermost",
            Self::Webhook => "Webhook",
            Self::CustomChannel => "Custom Channel",
        }
    }
}

/// An email, before it is addressed.
struct Letter {
    subject: String,
    message: String,
}

/// Whoever was paged, and where, for the emails.
struct Paged {
    project: String,
    name: Option<String>,
    email: String,
}

/// "Push, Email and Slack".
fn list(channels: &[&str]) -> String {
    match channels {
        [] => String::new(),
        [only] => (*only).to_string(),
        [others @ .., last] => format!("{} and {last}", others.join(", ")),
    }
}

/// The names in it are people's, so each is escaped: the template shows a message as it is.
fn letter_to_owners(
    page: &PageWithoutRule,
    fallback: &Fallback,
    paged: &Paged,
    policy: Option<(String, String)>,
) -> Letter {
    let (project, severity) = (escape_html(&paged.project), escape_html(&page.severity));
    let noun = page.noun;
    let person = match &paged.name {
        Some(name) => format!("{} ({})", escape_html(name), escape_html(&paged.email)),
        None => escape_html(&paged.email),
    };
    let nowhere = "so this page reached them on no channel at all. If they are the only responder on this escalation level, it reached nobody.";
    let (subject, went_out, how) = match fallback {
        Fallback::To(channels) => (
            format!("On-call fallback used in {}", paged.project),
            ", but has no notification rule configured for it",
            format!(
                "The page was delivered on their verified {} as a fallback, so nobody was dropped this time.",
                list(channels)
            ),
        ),
        Fallback::SwitchedOff => (
            format!("A page in {} reached nobody", paged.project),
            " and the page could not be delivered",
            format!("They have no notification rule for it, and the project has the fallback on people's verified methods switched off, {nowhere}"),
        ),
        Fallback::NoMethod => (
            format!("A page in {} reached nobody", paged.project),
            " and the page could not be delivered",
            format!("They have no notification rule for it and no verified notification method to fall back on, {nowhere}"),
        ),
    };
    let mut lines = vec![
        format!("{person} was paged for a {severity} {noun} in {project}{went_out}."),
        how,
    ];
    if let Some((name, link)) = policy {
        lines.push(format!(
            r#"On-call policy: <a href="{}">{}</a>"#,
            escape_html(&link),
            escape_html(&name)
        ));
    }
    lines.push(format!(
        "Ask them to add a rule for {severity} {noun} in User Settings &gt; How to Reach Me, or remove them from the escalation level if they are not meant to be paged for it."
    ));
    Letter {
        subject,
        message: lines.join("<br/><br/>"),
    }
}

fn letter_to_person(
    page: &PageWithoutRule,
    fallback: &Fallback,
    project: &str,
    rules_link: &str,
) -> Letter {
    let paged = format!(
        "You were paged for a {} {} in {}",
        escape_html(&page.severity),
        page.noun,
        escape_html(project)
    );
    let link = escape_html(rules_link);
    let link = format!(r#"<a href="{link}">{link}</a>"#);
    let could_not_reach_you = format!("A page in {project} could not reach you");
    let (subject, lines) = match fallback {
        Fallback::To(channels) => (
            format!("You were paged in {project} without a notification rule"),
            vec![
                format!("{paged}, but you have no notification rule configured for it. We reached you on your verified {} instead.", list(channels)),
                "That fallback is a safety net, not a setting: it ignores everything you may have configured about how and when you want to be reached.".to_string(),
                format!("Set up a rule so future pages arrive the way you want them to: {link}"),
            ],
        ),
        Fallback::SwitchedOff => (
            could_not_reach_you,
            vec![
                format!("{paged} and we could not deliver it. You have no notification rule for it, and the project has the fallback on people's verified methods switched off, so nothing was sent anywhere."),
                format!("Until you add a rule, every page like it that is routed to you is lost: {link}"),
            ],
        ),
        Fallback::NoMethod => (
            could_not_reach_you,
            vec![
                format!("{paged} and we could not deliver it. You have no notification rule for it and no verified notification method to fall back on, so nothing was sent anywhere."),
                format!("Until you add a verified notification method and a rule, every page routed to you is lost: {link}"),
            ],
        ),
    };
    Letter {
        subject,
        message: lines.join("<br/><br/>"),
    }
}

impl LiveNotificationDispatcher {
    /// Ends `page`, whose person chose not to get it, and says so in the log.
    pub(super) async fn note_opt_out(
        &self,
        page: &LoadedPageRow,
        scope: &RuleScope,
    ) -> Result<(), sqlx::Error> {
        let message = self.without_rule(page, scope).await.opted_out_message();
        self.note_page(
            page,
            UserOnCallPageStatus::Completed,
            &message,
            (STEP_SKIPPED, &message),
        )
        .await
    }

    /// Says in the log where `page` went, which none of its person's rules is for, and tells
    /// those who can change that.
    pub(super) async fn note_fallback(
        &self,
        page: &LoadedPageRow,
        scope: &RuleScope,
        fallback: Fallback,
    ) -> Result<(), sqlx::Error> {
        let without_rule = self.without_rule(page, scope).await;
        let (status, line_status, message) = match &fallback {
            Fallback::To(channels) => (
                UserOnCallPageStatus::Completed,
                STEP_NOTIFICATION_SENT,
                without_rule.fallback_message(channels),
            ),
            Fallback::SwitchedOff => (
                UserOnCallPageStatus::Error,
                STEP_ERROR,
                NO_RULES_MESSAGE.to_string(),
            ),
            Fallback::NoMethod => (
                UserOnCallPageStatus::Error,
                STEP_ERROR,
                no_method_message(self.person_named(page.user_id).await.as_deref()),
            ),
        };
        let noted = self
            .note_page(page, status, &message, (line_status, &message))
            .await;
        if noted.is_ok() || matches!(fallback, Fallback::To(_)) {
            self.tell_of_missing_rule(without_rule, fallback);
        }
        noted
    }

    /// What the log and the emails say of `page`. A severity whose name cannot be read is "this
    /// severity": no page waits for it.
    async fn without_rule(
        &self,
        page: &LoadedPageRow,
        (rule_types, is_incident_severity, severity_id): &RuleScope,
    ) -> PageWithoutRule {
        let sql = if *is_incident_severity {
            r#"SELECT "name" FROM "IncidentSeverity" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        } else {
            r#"SELECT "name" FROM "AlertSeverity" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        };
        let severity = sqlx::query_scalar::<_, Option<String>>(sql)
            .bind(severity_id)
            .fetch_optional(&self.pool)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(user_on_call_log_id = %page.user_on_call_log_id, %error, "Could not read the severity of a page for what the log says of it");
                None
            });
        PageWithoutRule::new(page, rule_types.first(), severity.flatten())
    }

    /// The person's name, or their address when they have none.
    async fn person_named(&self, user_id: Uuid) -> Option<String> {
        sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT COALESCE(NULLIF(btrim("name"), ''), NULLIF(btrim("email"), ''))
               FROM "User" WHERE "_id" = $1"#,
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%user_id, %error, "Could not read who a page could not reach for what the log says of it");
            None
        })
        .flatten()
    }

    /// Tells the owners of the page's policy, or the project's when it has none, and the person
    /// what became of `page`, behind it. Each is told once in a day for each kind of record, and
    /// nobody of a test: whoever sent that reads its result.
    fn tell_of_missing_rule(&self, page: PageWithoutRule, fallback: Fallback) {
        let Some(mail) = self.mail_service.clone().filter(|_| !page.is_test_page) else {
            return;
        };
        let dispatcher = self.clone();
        on_their_way::after_pages(async move {
            let paged = match dispatcher.paged(&page).await {
                Ok(Some(paged)) => paged,
                Ok(None) => return,
                Err(error) => return page.not_told("anybody", &error),
            };
            let (owners, ()) = tokio::join!(
                dispatcher.tell_owners(&mail, &page, &fallback, &paged),
                dispatcher.tell_person(&mail, &page, &fallback, &paged)
            );
            if let Err(error) = owners {
                page.not_told("the owners", &error);
            }
        });
    }

    async fn tell_owners(
        &self,
        mail: &MailService,
        page: &PageWithoutRule,
        fallback: &Fallback,
        paged: &Paged,
    ) -> Result<(), sqlx::Error> {
        let owners = self.owners(page.project_id, page.policy_id).await?;
        let policy = self.policy(page).await?;
        if !self.is_first_to_tell(&page.told_key("owners")).await {
            return Ok(());
        }
        if owners.is_empty() {
            tracing::error!(
                project_id = %page.project_id,
                user_id = %page.user_id,
                "Neither the on-call policy nor the project has an owner to tell that somebody was paged without a notification rule"
            );
        }
        let letter = letter_to_owners(page, fallback, paged, policy);
        for (owner, email) in owners {
            self.post(mail, page, owner, email, &letter).await;
        }
        Ok(())
    }

    async fn tell_person(
        &self,
        mail: &MailService,
        page: &PageWithoutRule,
        fallback: &Fallback,
        paged: &Paged,
    ) {
        if paged.email.is_empty() || !self.is_first_to_tell(&page.told_key("person")).await {
            return;
        }
        let rules = format!("user-settings/on-call-rules{}", page.tab);
        let letter = letter_to_person(
            page,
            fallback,
            &paged.project,
            &self.dashboard_link(page, &rules),
        );
        self.post(mail, page, page.user_id, paged.email.clone(), &letter)
            .await;
    }

    fn dashboard_link(&self, page: &PageWithoutRule, path: &str) -> String {
        format!(
            "{}/dashboard/{}/{path}",
            self.public_base_url.trim().trim_end_matches('/'),
            page.project_id
        )
    }

    /// Whoever was paged, and where. `None` once the project or they are gone.
    async fn paged(&self, page: &PageWithoutRule) -> Result<Option<Paged>, sqlx::Error> {
        let paged: Option<(String, Option<String>, String)> = sqlx::query_as(
            r#"SELECT COALESCE(NULLIF(btrim(project."name"), ''), 'your project'),
                      NULLIF(btrim(person."name"), ''), btrim(person."email")
               FROM "Project" project, "User" person
               WHERE project."_id" = $1 AND project."deletedAt" IS NULL
                 AND person."_id" = $2 AND person."deletedAt" IS NULL"#,
        )
        .bind(page.project_id)
        .bind(page.user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(paged.map(|(project, name, email)| Paged {
            project,
            name,
            email,
        }))
    }

    /// The name of the page's policy, and where the Dashboard shows it.
    async fn policy(
        &self,
        page: &PageWithoutRule,
    ) -> Result<Option<(String, String)>, sqlx::Error> {
        let Some(policy_id) = page.policy_id else {
            return Ok(None);
        };
        let name: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT NULLIF(btrim("name"), '') FROM "OnCallDutyPolicy"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(policy_id)
        .fetch_optional(&self.pool)
        .await?;
        let link = self.dashboard_link(page, &format!("on-call-duty/policies/{policy_id}"));
        Ok(name.map(|name| (name.unwrap_or_else(|| "View policy".to_string()), link)))
    }

    /// The owners of the policy, or the project's when it has none: members of the project, and
    /// of an owner team those who joined it.
    async fn owners(
        &self,
        project_id: Uuid,
        policy_id: Option<Uuid>,
    ) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
        let of_policy: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT DISTINCT person."_id", person."email"
               FROM "TeamMember" member
               JOIN "User" person ON person."_id" = member."userId"
                   AND person."deletedAt" IS NULL AND btrim(person."email") <> ''
               WHERE member."projectId" = $1 AND member."hasAcceptedInvitation" = TRUE
                 AND member."deletedAt" IS NULL
                 AND (EXISTS (SELECT 1 FROM "OnCallDutyPolicyOwnerUser" owner
                              WHERE owner."onCallDutyPolicyId" = $2
                                AND owner."userId" = member."userId"
                                AND owner."deletedAt" IS NULL)
                      OR EXISTS (SELECT 1 FROM "OnCallDutyPolicyOwnerTeam" owner
                                 WHERE owner."onCallDutyPolicyId" = $2
                                   AND owner."teamId" = member."teamId"
                                   AND owner."deletedAt" IS NULL))
               ORDER BY person."email""#,
        )
        .bind(project_id)
        .bind(policy_id)
        .fetch_all(&self.pool)
        .await?;
        if !of_policy.is_empty() {
            return Ok(of_policy);
        }
        sqlx::query_as(
            r#"SELECT DISTINCT person."_id", person."email"
               FROM "TeamPermission" permission
               JOIN "TeamMember" member ON member."teamId" = permission."teamId"
                   AND member."projectId" = permission."projectId"
                   AND member."hasAcceptedInvitation" = TRUE AND member."deletedAt" IS NULL
               JOIN "User" person ON person."_id" = member."userId"
                   AND person."deletedAt" IS NULL AND btrim(person."email") <> ''
               WHERE permission."projectId" = $1 AND permission."permission" = 'ProjectOwner'
                 AND COALESCE(permission."isBlockPermission", FALSE) = FALSE
                 AND permission."deletedAt" IS NULL
               ORDER BY person."email""#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Whether nobody was told what `key` names in the last day, on any server.
    async fn is_first_to_tell(&self, key: &str) -> bool {
        let told = || "1".to_string();
        let shared = self.cache.as_deref().and_then(|cache| cache.as_valkey());
        if let Some(valkey) = shared {
            match valkey.set_if_absent(key, told(), TOLD_AGAIN_AFTER).await {
                Ok(is_first) => return is_first,
                Err(error) => {
                    tracing::warn!(%error, "Could not read whether people were told of a page without a notification rule today");
                }
            }
        }
        let here = TOLD_HERE.set_if_absent(key, told(), TOLD_AGAIN_AFTER);
        here.await.unwrap_or(true)
    }

    /// Sends `letter`. Somebody it does not reach keeps nobody else from getting theirs.
    async fn post(
        &self,
        mail: &MailService,
        page: &PageWithoutRule,
        user_id: Uuid,
        email: String,
        letter: &Letter,
    ) {
        let vars = Map::from_iter([
            ("subject".to_string(), json!(letter.subject)),
            ("message".to_string(), json!(letter.message)),
        ]);
        let outgoing = OutgoingEmail {
            to_email: email,
            envelope: EmailEnvelope {
                subject: letter.subject.clone(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_string()),
                vars,
                ..EmailEnvelope::default()
            },
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            project_id: Some(page.project_id.to_string()),
            about: EmailAbout {
                user_id: Some(user_id.to_string()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        if let Err(error) = mail.send(&outgoing, &options).await {
            tracing::error!(
                project_id = %page.project_id,
                %user_id,
                %error,
                "Could not email somebody that a page had no notification rule"
            );
        }
    }
}
