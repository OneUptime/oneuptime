//! What a project's owners are told when its own account with a phone provider, or its own mail
//! server, stops sending (Node's `ProjectSenderFailingOwnerNotice`): what stopped, since when and
//! for whom, why, and where to put it right. It goes out through the server's own email: a mail
//! server that fails would not deliver it.

use std::sync::Arc;

use ou_config::escape::escape_html;
use ou_db_pg::project_people::owners;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use sqlx::PgPool;
use uuid::Uuid;

use crate::email_service::MailService;
use crate::project_messaging::project_name;
use crate::project_sending::{FailingSender, Stopped};
use crate::sending_settings::environment;
use crate::twilio_errors::{twilio_error_code_action, twilio_error_code_meaning, with_twilio_code};
use crate::workspace_broken_state::{dashboard_url, email_person, english_time};

/// A sender of a project's that started to fail.
#[derive(Debug, Clone)]
pub(crate) struct FailingNotice {
    pub(crate) project_id: Uuid,
    /// The configuration's name.
    pub(crate) config: String,
    /// The phone provider it is of, or "SMTP".
    pub(crate) kind: &'static str,
    pub(crate) failing: FailingSender,
}

impl FailingNotice {
    /// The email about it: its subject, and its message as HTML.
    fn email(&self, project: &str, dashboard: Option<&str>) -> (String, String) {
        let Self { config, kind, .. } = self;
        let FailingSender {
            stopped,
            since,
            said,
            code,
        } = &self.failing;
        let (what, have, lost) = match stopped {
            Stopped::SmsAndCalls => ("SMS and phone calls", "have", "the SMS and calls sent through it - on-call pages and status page subscribers' included - don't arrive"),
            Stopped::Sms => ("SMS", "have", "the SMS sent through it - on-call pages and status page subscribers' included - don't arrive"),
            Stopped::Calls => ("Phone calls", "have", "the calls made through it - on-call pages included - don't arrive"),
            Stopped::Email => ("Email", "has", "the email sent through it - to status page subscribers - doesn't arrive"),
        };
        let (table, anchor) = match stopped {
            Stopped::Email => ("Custom SMTP Configs", "custom-smtp-configs"),
            _ => ("Twilio Config", "twilio-config"),
        };
        let code = code.as_deref();
        let advice = [
            code.and_then(twilio_error_code_meaning),
            code.and_then(twilio_error_code_action),
        ];
        let said = said.as_deref().unwrap_or_default();
        // Only Twilio gives codes. The other words can be OneUptime's own: nobody answered.
        let why = match code {
            Some(code) => format!("Twilio said: {}", with_twilio_code(code, said)),
            None if said.is_empty() => String::new(),
            None => format!("The last one failed with: {said}"),
        };
        let parts = [
            format!(
                "{what} through the {kind} config {config} of {project} {have} failed since {}, so {lost}.",
                english_time(*since)
            ),
            advice.into_iter().flatten().collect::<Vec<_>>().join(" "),
            why,
            format!("Put it right in Project Settings > Notifications > Notification Channels > More settings > {table}, where the config's row says when it works again. You get one email each time it stops working."),
        ];
        let mut parts: Vec<String> = parts
            .iter()
            .filter(|part| !part.is_empty())
            .map(|part| escape_html(part))
            .collect();
        if let Some(dashboard) = dashboard {
            let project = self.project_id;
            let link = format!("{dashboard}/{project}/settings/notification-settings#{anchor}");
            let link = escape_html(&link);
            parts.push(format!(r#"<a href="{link}">{link}</a>"#));
        }
        (
            format!("{kind} config {config} isn't sending for {project}"),
            parts.join(" <br/> <br/> "),
        )
    }
}

/// Emails the project's owners about it. Gives whether that is done: one of the emails was
/// taken, or there is nobody to tell.
pub(crate) async fn tell_owners(pool: &PgPool, mail: &MailService, notice: &FailingNotice) -> bool {
    let project_id = notice.project_id;
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = PgService::new(executor, PgServiceConfig::without_key());
    let owners = match owners(&service, project_id).await {
        Ok(owners) => owners,
        Err(error) => {
            tracing::error!(%project_id, %error, "The owners of a project could not be read, to tell them that a sender of theirs fails");
            return false;
        }
    };
    let project = project_name(pool, project_id).await;
    let project = project.ok().flatten().filter(|name| !name.is_empty());
    let project = project.as_deref().unwrap_or("your project");
    let dashboard = environment().ok().and_then(|env| dashboard_url(&env));
    let (subject, html) = notice.email(project, dashboard.as_deref());
    let mut is_told = owners.is_empty();
    for owner in owners {
        match email_person(mail, project_id, owner, &subject, &html).await {
            Ok(()) => is_told = true,
            Err(error) => {
                tracing::error!(%project_id, %error, "An owner of a project could not be told that a sender of theirs fails");
            }
        }
    }
    is_told
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;

    use super::*;

    const DASHBOARD: Option<&str> = Some("https://oneuptime.example.com/dashboard");
    const SETTINGS: &str =
        "https://oneuptime.example.com/dashboard/00000000-0000-0000-0000-000000000000/settings/notification-settings";

    fn notice(
        (kind, config): (&'static str, &str),
        stopped: Stopped,
        said: Option<&str>,
        code: Option<&str>,
    ) -> FailingNotice {
        FailingNotice {
            project_id: Uuid::nil(),
            config: config.to_owned(),
            kind,
            failing: FailingSender {
                stopped,
                // 4 December 2026, 9:00 UTC.
                since: DateTime::from_timestamp(1_796_374_800, 0).unwrap_or_default(),
                said: said.map(str::to_owned),
                code: code.map(str::to_owned),
            },
        }
    }

    #[test]
    fn it_says_what_stopped_since_when_why_and_where_to_put_it_right() {
        let twilio = ("Twilio", "On-call <Twilio>");
        let refused = notice(
            twilio,
            Stopped::SmsAndCalls,
            Some("Authenticate"),
            Some("20003"),
        );
        let (subject, html) = refused.email("Acme <Production>", DASHBOARD);
        assert_eq!(
            subject,
            "Twilio config On-call <Twilio> isn't sending for Acme <Production>"
        );
        let link = format!("{SETTINGS}#twilio-config");
        assert_eq!(
            html.split(" <br/> <br/> ").collect::<Vec<_>>(),
            [
                "SMS and phone calls through the Twilio config On-call &lt;Twilio&gt; of Acme &lt;Production&gt; have failed since 2026-12-04 09:00 UTC, so the SMS and calls sent through it - on-call pages and status page subscribers&#39; included - don&#39;t arrive.",
                "Twilio did not accept the account&#39;s credentials. Check the Account SID and Auth Token of the Twilio account it went out on.",
                "Twilio said: Authenticate (Twilio error 20003)",
                "Put it right in Project Settings &gt; Notifications &gt; Notification Channels &gt; More settings &gt; Twilio Config, where the config&#39;s row says when it works again. You get one email each time it stops working.",
                &format!(r#"<a href="{link}">{link}</a>"#),
            ]
        );

        let password = "535 5.7.8 Authentication credentials invalid";
        let mail = notice(("SMTP", "Page mail"), Stopped::Email, Some(password), None);
        let (subject, html) = mail.email("Acme", DASHBOARD);
        assert_eq!(subject, "SMTP config Page mail isn't sending for Acme");
        let link = format!("{SETTINGS}#custom-smtp-configs");
        assert_eq!(
            html.split(" <br/> <br/> ").collect::<Vec<_>>(),
            [
                "Email through the SMTP config Page mail of Acme has failed since 2026-12-04 09:00 UTC, so the email sent through it - to status page subscribers - doesn&#39;t arrive.",
                "The last one failed with: 535 5.7.8 Authentication credentials invalid",
                "Put it right in Project Settings &gt; Notifications &gt; Notification Channels &gt; More settings &gt; Custom SMTP Configs, where the config&#39;s row says when it works again. You get one email each time it stops working.",
                &format!(r#"<a href="{link}">{link}</a>"#),
            ]
        );
    }

    #[test]
    fn it_names_sms_or_calls_alone_and_leaves_out_what_is_not_known() {
        for (stopped, says) in [
            (
                Stopped::Sms,
                "SMS through the Telnyx config Pages of Acme have failed since 2026-12-04 09:00 UTC, so the SMS sent through it",
            ),
            (
                Stopped::Calls,
                "Phone calls through the Telnyx config Pages of Acme have failed since 2026-12-04 09:00 UTC, so the calls made through it",
            ),
        ] {
            let (_, html) = notice(("Telnyx", "Pages"), stopped, None, None).email("Acme", None);
            assert!(html.starts_with(says), "{html}");
            for absent in ["said:", "failed with", "<a "] {
                assert!(!html.contains(absent), "{absent}: {html}");
            }
        }
    }
}
