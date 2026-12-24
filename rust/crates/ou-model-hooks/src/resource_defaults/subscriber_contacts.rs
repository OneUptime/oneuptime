//! What a status page's subscriber is reached at (Node's `SubscriberRestrictions`,
//! `SubscriberContactKey` and `StatusPageSubscriberService.getCreateLimit`): the email addresses a
//! page takes, the form a phone number is kept in, and that a page has one subscription of each
//! contact, however it is written. A visitor's sign-up and a subscriber the team adds are held to
//! the same.

use super::*;
use ou_crypto::read_stored_value;
use ou_db_pg::hooks::create_limit::{project_lock_key, CreateLimit};
use ou_db_pg::typed_values::phone;
use ou_db_pg::PostgresErrorTranslator;
use sqlx::PgConnection;
use std::fmt;

/// The most domains the Allowed Email Domains of a page may hold.
const MAX_ALLOWED_EMAIL_DOMAINS: usize = 100;

/// What a visitor who signs up is told when their contact is subscribed to the page.
pub const ALREADY_SUBSCRIBED_MESSAGE: &str = "You are already subscribed to this status page.";

/// The domains in a page's Allowed Email Domains: separated by white space, commas or semicolons,
/// in small letters, without the `@` some write before one, each once.
pub fn allowed_email_domains(list: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    list.split(|c: char| js::is_space(c) || matches!(c, ',' | ';'))
        .map(|domain| domain.trim_start_matches('@').to_lowercase())
        .filter(|domain| !domain.is_empty() && seen.insert(domain.clone()))
        .collect()
}

/// Why `domains` cannot be saved as the Allowed Email Domains of a page.
pub(super) fn allowed_email_domains_problem(domains: &[String]) -> Option<String> {
    let is_no_domain = |domain: &&String| !is_valid_email_domain_entry(domain);
    if let Some(entry) = domains.iter().find(is_no_domain) {
        return Some(format!(
            "{} is not a valid domain. Enter one domain per line, such as acme.com.",
            js::refused_value(entry)
        ));
    }
    (domains.len() > MAX_ALLOWED_EMAIL_DOMAINS).then(|| {
        format!("Allowed Email Domains can hold at most {MAX_ALLOWED_EMAIL_DOMAINS} domains.")
    })
}

/// Whether `email` is at one of a page's `domains`, or at a subdomain of one: `eu.acme.com` for
/// `acme.com`. A page without any takes every address.
pub fn is_email_at_allowed_domain(email: &str, domains: &[String]) -> bool {
    if domains.is_empty() {
        return true;
    }
    let address = js::trim(email).to_lowercase();
    let Some((_, domain)) = address.split_once('@') else {
        return false;
    };
    // Text with a second "@" is no one address.
    !domain.contains('@')
        && domains.iter().any(|allowed| {
            domain
                .strip_suffix(allowed.as_str())
                .is_some_and(|before| before.is_empty() || before.ends_with('.'))
        })
}

/// What an email address at another domain than a page's `domains` is refused with.
pub fn domain_not_allowed_message(domains: &[String]) -> String {
    let named = match domains {
        [] => String::new(),
        [only] => only.clone(),
        [first @ .., last] => format!("{} or {last}", first.join(", ")),
    };
    format!("Only email addresses at {named} can subscribe to this status page.")
}

/// A phone number as a subscriber's row holds it and as it is dialled: in the form of E.164, a `+`
/// and digits, when it was typed with its country code, which follows a `+` or the `00` that most
/// countries dial out with. One typed without it is its digits: they do not say which country it
/// is in. `None` for what is no phone number.
pub fn subscriber_phone(typed: &str) -> Option<String> {
    let number = phone(typed).ok()?;
    let digits: String = number.chars().filter(char::is_ascii_digit).collect();
    if number.starts_with('+') || digits.starts_with("00") {
        return Some(format!("+{}", phone_line(&number)));
    }
    Some(digits)
}

/// What a visitor is told who signs a contact up again while the link that confirms its
/// subscription still works. It was sent to the contact itself, so only its owner has it.
/// `column` is the contact's.
pub fn confirmation_link_sent_message(column: &str) -> &'static str {
    match column {
        "subscriberEmail" => "We already sent a link to confirm this subscription to this email address. Open it to subscribe, and check your spam folder if you cannot find it. The link works for 24 hours; after that, you can sign up again for a new one.",
        "subscriberPhone" => "We already sent a link to confirm this subscription to this phone number. Open it to subscribe. The link works for 24 hours; after that, you can sign up again for a new one.",
        _ => "We already sent a link to confirm this subscription. Open it to subscribe. The link works for 24 hours; after that, you can sign up again for a new one.",
    }
}

/// The subscriptions of a page that are on and may be of the contacts asked about: of an address
/// and a phone line, and every one with a webhook of a kind asked about, whose addresses are kept
/// encrypted.
const SUBSCRIPTIONS_OF_CONTACTS: &str = r#"
    SELECT to_jsonb(subscription) FROM (
        SELECT "subscriberEmail", "subscriberPhone", "slackIncomingWebhookUrl",
               "microsoftTeamsIncomingWebhookUrl", "subscriberWebhook",
               "isUnsubscribed", "isSubscriptionConfirmed", "createdAt"
        FROM "StatusPageSubscriber"
        WHERE "statusPageId" = $1 AND "deletedAt" IS NULL AND "isUnsubscribed" IS NOT TRUE
          AND (LOWER("subscriberEmail") = $2
            OR regexp_replace("subscriberPhone", '[^0-9]', '', 'g') IN ($3, '00' || $3)
            OR ($4 AND "slackIncomingWebhookUrl" IS NOT NULL)
            OR ($5 AND "microsoftTeamsIncomingWebhookUrl" IS NOT NULL)
            OR ($6 AND "subscriberWebhook" IS NOT NULL))
    ) AS subscription"#;

/// A new subscription's contacts, each held by one subscription of a page: asked with the
/// `INSERT`, under a lock on the page, for of creates made at the same moment - a double click, a
/// sign-up and the team - each finds the contact free before any of the others is written.
pub struct SubscriberContactLimit {
    lock_key: String,
    status_page_id: Uuid,
    contacts: Vec<(&'static str, String)>,
    now: DateTime<Utc>,
    is_sign_up: bool,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
}

impl fmt::Debug for SubscriberContactLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubscriberContactLimit")
            .field("lock_key", &self.lock_key)
            .finish_non_exhaustive()
    }
}

impl SubscriberContactLimit {
    /// For a subscription of `contacts` - each a column of the subscriber's and what is written
    /// to it - which the team adds to a page of a project at `now`. The webhooks of the page's
    /// subscribers are read with `secrets`: the server's `ENCRYPTION_SECRET` and the one before.
    pub fn new(
        project_id: Uuid,
        status_page_id: Uuid,
        contacts: Vec<(&'static str, String)>,
        now: DateTime<Utc>,
        secrets: (&str, Option<&str>),
    ) -> Self {
        let name = format!("status-page-subscriber-contacts:{status_page_id}");
        Self {
            lock_key: project_lock_key(&name, project_id),
            status_page_id,
            contacts,
            now,
            is_sign_up: false,
            encryption_secret: secrets.0.to_string(),
            previous_encryption_secret: secrets.1.map(str::to_string),
        }
    }

    /// The same for a visitor who signs up, who is told about their own subscription.
    #[must_use]
    pub const fn of_a_sign_up(mut self) -> Self {
        self.is_sign_up = true;
        self
    }

    fn contact(&self, column: &str) -> Option<&str> {
        self.contacts
            .iter()
            .find(|(named, _)| *named == column)
            .map(|(_, contact)| contact.as_str())
    }

    /// `row` with its webhooks as they were written.
    fn readable(&self, mut row: PgRow) -> PgRow {
        for (_, value) in row.iter_mut().filter(|(column, _)| is_webhook(column)) {
            let written = value.as_str().and_then(|stored| {
                read_stored_value(
                    stored,
                    &self.encryption_secret,
                    self.previous_encryption_secret.as_deref(),
                )
            });
            *value = written.map_or(Value::Null, Value::String);
        }
        row
    }

    /// What the create is refused with while subscriptions hold its contact, one of them
    /// confirmed or none.
    fn refusal(&self, is_confirmed: bool) -> DbError {
        if !self.is_sign_up {
            return DbError::BadData(CONTACT_ALREADY_SUBSCRIBED_MESSAGE.to_string());
        }
        if is_confirmed {
            return DbError::BadData(ALREADY_SUBSCRIBED_MESSAGE.to_string());
        }
        let column = self.contacts.first().map_or("", |(column, _)| *column);
        DbError::TooManyRequests(confirmation_link_sent_message(column).to_string())
    }
}

/// Whether a contact's column holds a webhook, which is kept encrypted.
fn is_webhook(column: &str) -> bool {
    !matches!(column, "subscriberEmail" | "subscriberPhone")
        && SUBSCRIBER_CONTACT_COLUMNS.contains(&column)
}

#[async_trait]
impl CreateLimit for SubscriberContactLimit {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    async fn check(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let rows: Vec<Value> = sqlx::query_scalar(SUBSCRIPTIONS_OF_CONTACTS)
            .bind(self.status_page_id)
            .bind(self.contact("subscriberEmail").map(str::to_lowercase))
            .bind(self.contact("subscriberPhone").map(phone_line))
            .bind(self.contact("slackIncomingWebhookUrl").is_some())
            .bind(self.contact("microsoftTeamsIncomingWebhookUrl").is_some())
            .bind(self.contact("subscriberWebhook").is_some())
            .fetch_all(connection)
            .await
            .map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, None))?;
        let confirmed: Vec<bool> = rows
            .iter()
            .filter_map(Value::as_object)
            .map(|row| self.readable(row.clone()))
            .filter(|row| {
                has_one_of_contacts(row, &self.contacts) && subscriber_holds_contact(row, self.now)
            })
            .map(|row| row.get("isSubscriptionConfirmed") == Some(&Value::Bool(true)))
            .collect();
        if confirmed.is_empty() {
            return Ok(());
        }
        Err(self.refusal(confirmed.contains(&true)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_at_a_subdomain_of_an_allowed_domain_is_at_it() {
        let list = "@Example.com\tpartner.example,shop.example;example.com\r\n mail.example.org ";
        let domains = allowed_email_domains(list);
        assert_eq!(
            domains,
            [
                "example.com",
                "partner.example",
                "shop.example",
                "mail.example.org"
            ]
        );
        for address in [
            "ann@example.com",
            " Ann@Mail.EXAMPLE.com ",
            "ann@eu.mail.example.com",
            "ann@shop.example",
        ] {
            assert!(is_email_at_allowed_domain(address, &domains), "{address}");
        }
        for address in [
            "ann@notexample.com",
            "ann@example.org",
            "ann@example.com.example.net",
            "ann@com",
            "ann@example.net@example.com",
            "ann@",
            "example.com",
            "",
        ] {
            assert!(!is_email_at_allowed_domain(address, &domains), "{address}");
        }
        assert!(is_email_at_allowed_domain("ann@example.net", &[]));
    }

    #[test]
    fn a_refused_address_is_told_every_allowed_domain() {
        for (list, named) in [
            ("a.example", "a.example"),
            ("a.example b.example", "a.example or b.example"),
            (
                "a.example b.example c.example",
                "a.example, b.example or c.example",
            ),
        ] {
            assert_eq!(
                domain_not_allowed_message(&allowed_email_domains(list)),
                format!("Only email addresses at {named} can subscribe to this status page.")
            );
        }
    }

    #[test]
    fn a_list_is_refused_for_what_is_no_domain_and_for_too_many() {
        let problem = |list: &str| allowed_email_domains_problem(&allowed_email_domains(list));
        assert_eq!(problem(""), None);
        assert_eq!(
            problem("example.com, shop").as_deref(),
            Some("shop is not a valid domain. Enter one domain per line, such as acme.com.")
        );
        let many = |count: usize| {
            let named: Vec<String> = (0..count).map(|nth| format!("d{nth}.example")).collect();
            named.join(";")
        };
        assert_eq!(problem(&many(100)), None);
        assert_eq!(
            problem(&many(101)).as_deref(),
            Some("Allowed Email Domains can hold at most 100 domains.")
        );
    }

    #[test]
    fn a_phone_number_is_kept_in_one_form_however_it_is_typed() {
        for typed in [
            "+14155550100",
            "+1 (415) 555-0100",
            "+1 415.555.0100",
            " 0014155550100 ",
            "00 1 (415) 555-0100",
        ] {
            assert_eq!(
                subscriber_phone(typed).as_deref(),
                Some("+14155550100"),
                "{typed}"
            );
        }
        // Without its country code it is not known which country it is in.
        assert_eq!(
            subscriber_phone("(415) 555-0100").as_deref(),
            Some("4155550100")
        );
        for typed in ["", "123", "+1-555-abc-1234", "+12345678901234567890"] {
            assert_eq!(subscriber_phone(typed), None, "{typed}");
        }
    }

    /// What it reads webhooks with is no part of what a log says of it.
    #[test]
    fn a_limit_shows_no_secret() {
        let page = Uuid::nil();
        let contacts = vec![("subscriberEmail", "ann@example.com".to_string())];
        let secrets = ("a-secret", Some("an-older-one"));
        let limit = SubscriberContactLimit::new(page, page, contacts, Utc::now(), secrets);
        let shown = format!("{limit:?}");
        assert!(shown.contains(limit.lock_key()), "{shown}");
        assert!(!shown.contains("a-secret") && !shown.contains("an-older-one"));
    }
}
