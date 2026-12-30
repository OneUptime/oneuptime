//! What a chat says of a notice that has no words of its own for it: a headline, what its text
//! message says, and a link to the page its push opens. The text message itself has no link, which
//! would make it longer, and dearer.

use super::{escape_html_basic, SendUserNotificationRequest};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_notifications::InstallationBrand;
use std::borrow::Cow;

/// They name a record, and anybody can have put anything in its title.
pub(super) struct ChatWords<'a> {
    headline: Cow<'a, str>,
    said: Cow<'a, str>,
    /// What the link says, and where it leads.
    link: Option<(String, &'a str)>,
}

impl<'a> ChatWords<'a> {
    pub(super) fn of(notice: &'a SendUserNotificationRequest, brand: &InstallationBrand) -> Self {
        let headline = match notice.email_envelope.subject.trim() {
            "" => "OneUptime notification",
            subject => subject,
        };
        let said = notice.sms_message.as_str();
        // The text of a cost report has the address in it.
        let page = notice.push_url.as_deref();
        let page = page.filter(|page| !page.is_empty() && !said.contains(*page));
        Self {
            headline: brand.text(headline),
            said: brand.text(said),
            link: page.map(|page| (brand.view_in_product(), page)),
        }
    }

    /// For Slack, Microsoft Teams and Mattermost.
    pub(super) fn markdown(&self) -> String {
        let link = self.link.as_ref();
        let link = link.map(|(says, page)| FeedMarkdown::link(MarkdownArg::Text(says), page));
        let mut message = FeedMarkdown::builder()
            .lit("🔔 **")
            .text(&self.headline)
            .lit("**\n\n")
            .text(&self.said);
        if let Some(link) = &link {
            message = message.lit("\n\n").markdown(link);
        }
        message.build().into_string()
    }

    /// For Telegram.
    pub(super) fn html(&self) -> String {
        let mut html = format!(
            "🔔 <b>{}</b>\n\n{}",
            escape_html_basic(&self.headline),
            escape_html_basic(&self.said)
        );
        if let Some((says, page)) = &self.link {
            html.push_str(&format!(
                "\n\n<a href=\"{}\">{}</a>",
                escape_html_basic(page),
                escape_html_basic(says)
            ));
        }
        html
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user_notifications::{NotificationAbout, NotificationChannelsScope};
    use ou_notifications::email_templates::EmailEnvelope;
    use uuid::Uuid;

    /// A page with every character that could end a link in one of the chats.
    const PAGE: &str = "https://oneuptime.example.com/dashboard/p/incidents/i?tab=notes&n=(1)";

    fn notice(subject: &str, text: &str, page: Option<&str>) -> SendUserNotificationRequest {
        SendUserNotificationRequest {
            project_id: Uuid::nil(),
            user_id: Uuid::nil(),
            event_type: String::new(),
            channels: NotificationChannelsScope::ChatOnly,
            email_envelope: EmailEnvelope {
                subject: subject.to_string(),
                ..EmailEnvelope::default()
            },
            sms_message: text.to_string(),
            call_message: String::new(),
            push_title: String::new(),
            push_body: String::new(),
            push_url: page.map(str::to_string),
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout::default(),
        }
    }

    /// As Markdown and as HTML, from an installation that goes by OneUptime's name.
    fn words_of(notice: &SendUserNotificationRequest) -> (String, String) {
        let words = ChatWords::of(notice, &InstallationBrand::default());
        (words.markdown(), words.html())
    }

    #[test]
    fn a_chat_links_to_the_page_the_push_opens() {
        let title =
            "Checkout is down</b> <a href=\"https://example.com\">[fix](https://example.com)";
        let notice = notice(
            &format!("[New Incident INC-7] - {title}"),
            &format!("OneUptime: New incident created: INC-7 ({title})."),
            Some(PAGE),
        );
        let (markdown, html) = words_of(&notice);
        let link = "\n\n[View in OneUptime](https://oneuptime.example.com/dashboard/p/incidents/i?tab=notes&n=%281%29)";
        assert!(markdown.ends_with(link), "{markdown}");
        assert_eq!(markdown.matches("](").count(), 3, "{markdown}");
        assert_eq!(markdown.matches("\\[fix\\](").count(), 2, "{markdown}");

        let link = "\n\n<a href=\"https://oneuptime.example.com/dashboard/p/incidents/i?tab=notes&amp;n=(1)\">View in OneUptime</a>";
        assert!(html.ends_with(link), "{html}");
        assert_eq!(html.matches("<a ").count(), 1, "{html}");
        assert_eq!(html.matches("</b>").count(), 1, "{html}");
    }

    #[test]
    fn a_chat_has_one_link_or_none_when_there_is_no_page() {
        let report = notice(
            "Cloud costs of last week",
            &format!("OneUptime: Your clouds cost $120. {PAGE} Turn off in User Settings."),
            Some(PAGE),
        );
        let (markdown, html) = words_of(&report);
        assert_eq!(markdown.matches("https://").count(), 1, "{markdown}");
        assert_eq!(html.matches("https://").count(), 1, "{html}");

        for page in [None, Some("")] {
            let (markdown, html) = words_of(&notice("A run ended", "OneUptime: It ended.", page));
            assert_eq!(markdown, "🔔 **A run ended**\n\nOneUptime: It ended.");
            assert_eq!(html, "🔔 <b>A run ended</b>\n\nOneUptime: It ended.");
        }
    }

    #[test]
    fn an_installation_goes_by_its_own_name_in_a_chat() {
        let brand = InstallationBrand {
            product_name: Some("Acme Watch".to_string()),
            ..InstallationBrand::default()
        };
        for subject in ["OneUptime AI handed SEC-1 to people", ""] {
            let notice = notice(subject, "OneUptime: SEC-1 is yours.", Some(PAGE));
            let words = ChatWords::of(&notice, &brand);
            for message in [words.markdown(), words.html()] {
                assert!(message.contains("View in Acme Watch"), "{message}");
                assert!(!message.contains("OneUptime"), "{message}");
            }
        }
    }
}
