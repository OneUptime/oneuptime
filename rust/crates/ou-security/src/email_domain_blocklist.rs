//! Email domains a master admin keeps from signing up.
//!
//! Admin Dashboard > Settings > Authentication has a list of email domains
//! (`GlobalConfig.blockedEmailDomains`). An address at one of them makes no
//! account, as an address at a disposable email service makes none on
//! OneUptime Cloud ([`crate::disposable_email`]): not by signing up with a
//! password (an invitation's included), not by signing in with Google or
//! Microsoft for the first time, and an account's address is not changed to
//! one. It takes effect on the next sign-up, with no restart, and holds on any
//! server, a self-hosted one too: a master admin listed the domain.
//!
//! Accounts that exist at a listed domain are left as they are: they sign in
//! as before.
//!
//! The list is what the admin typed: domains one a line, or separated by
//! commas, semicolons or spaces. `@example.com`, `*.example.com` and an
//! address pasted whole (`someone@example.com`) each list `example.com`. A
//! subdomain of a listed domain is listed too (`mail.example.com`), as with
//! the disposable list; a top-level domain on its own never matches.
//!
//! The refusal says nothing about accounts: it is the same for every address
//! at the domain, whether one has an account or not, and is given before any
//! account is looked up.

use crate::disposable_email::{self, domain_of, DISPOSABLE_EMAIL_SIGN_UP_MESSAGE};
use ou_config::each_once;

/// What an address at a domain a master admin blocked is told where an
/// address at a disposable email service is: the same for every address at
/// the domain, whether one has an account or not
/// (`BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE`).
pub const BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE: &str = "Sign-ups with email addresses at this domain are not allowed on this server. Use a different email address.";

/// The domains `list` names: lower case, each once, in the order typed.
pub fn parse(list: Option<&str>) -> Vec<String> {
    let mut domains: Vec<String> = Vec::new();
    let Some(list) = list else {
        return domains;
    };
    for entry in list.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let mut domain = entry.trim().to_lowercase();
        if let Some(at) = domain.rfind('@') {
            domain = domain[at + 1..].to_string();
        }
        loop {
            if let Some(rest) = domain.strip_prefix("*.") {
                domain = rest.to_string();
            } else if let Some(rest) = domain.strip_prefix('.') {
                domain = rest.to_string();
            } else {
                break;
            }
        }
        let domain = domain.trim_end_matches('.').to_string();
        if !domain.is_empty() {
            domains.push(domain);
        }
    }
    each_once(domains)
}

/// Whether the address's domain, or a domain it is a subdomain of, is in
/// `domains` (as [`parse`] gives them). A top-level domain on its own is
/// never one.
pub fn is_listed(email: &str, domains: &[String]) -> bool {
    if domains.is_empty() {
        return false;
    }
    let Some(domain) = domain_of(email) else {
        return false;
    };
    let labels: Vec<&str> = domain.split('.').collect();
    (0..labels.len().saturating_sub(1)).any(|start| {
        labels.get(start..).is_some_and(|rest| {
            let suffix = rest.join(".");
            domains.contains(&suffix)
        })
    })
}

/// What an address that may not have an account is told, or `None` when it
/// may have one: a disposable email service's (OneUptime Cloud, where
/// `is_billing_enabled`, only), then a domain a master admin blocked in
/// `blocked_list` (`GlobalConfig.blockedEmailDomains`, as typed).
pub fn account_refusal(
    email: &str,
    is_billing_enabled: bool,
    blocked_list: Option<&str>,
) -> Option<&'static str> {
    if disposable_email::is_refused_for_account(email, is_billing_enabled) {
        return Some(DISPOSABLE_EMAIL_SIGN_UP_MESSAGE);
    }
    if is_listed(email, &parse(blocked_list)) {
        return Some(BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_read_however_it_was_typed() {
        assert_eq!(
            parse(Some(
                " Blocked-Mail.test\n@junk-inbox.test, *.wildcard.test;.leading-dot.test\r\nsomeone@pasted.test  trailing-dot.test.. \n\n"
            )),
            vec![
                "blocked-mail.test",
                "junk-inbox.test",
                "wildcard.test",
                "leading-dot.test",
                "pasted.test",
                "trailing-dot.test",
            ]
        );
    }

    #[test]
    fn a_domain_is_listed_once_and_nothing_is_listed_without_a_list() {
        assert_eq!(
            parse(Some(
                "blocked-mail.test BLOCKED-MAIL.test @blocked-mail.test"
            )),
            vec!["blocked-mail.test"]
        );
        assert!(parse(None).is_empty());
        assert!(parse(Some("")).is_empty());
        assert!(parse(Some(" , ; \n *. @ ")).is_empty());
    }

    #[test]
    fn an_address_at_a_listed_domain_or_its_subdomains_is_listed() {
        let list = parse(Some("blocked-mail.test\nschool.test"));
        for email in [
            "someone@blocked-mail.test",
            "  Someone@Blocked-Mail.TEST ",
            "someone@blocked-mail.test.",
            "someone@mail.blocked-mail.test",
            "someone@mail.school.test",
        ] {
            assert!(is_listed(email, &list), "{email}");
        }
    }

    #[test]
    fn an_address_elsewhere_is_not_listed() {
        let list = parse(Some("blocked-mail.test"));
        for email in [
            "someone@notblocked-mail.test",
            "someone@blocked-mail.test.au",
            "someone@example.com",
            "blocked-mail.test",
            "someone@",
            "",
        ] {
            assert!(!is_listed(email, &list), "{email}");
        }
    }

    #[test]
    fn a_top_level_domain_on_its_own_never_matches() {
        let list = parse(Some("test\ncom"));
        assert!(!is_listed("someone@blocked-mail.test", &list));
        assert!(!is_listed("someone@example.com", &list));
    }

    #[test]
    fn a_disposable_address_is_refused_first_and_only_on_oneuptime_cloud() {
        let disposable = "someone@mailinator.com";
        assert_eq!(
            account_refusal(disposable, true, Some("mailinator.com")),
            Some(DISPOSABLE_EMAIL_SIGN_UP_MESSAGE)
        );
        assert_eq!(account_refusal(disposable, false, None), None);
        assert_eq!(
            account_refusal(disposable, false, Some("mailinator.com")),
            Some(BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE)
        );
    }

    #[test]
    fn a_blocked_domain_is_refused_on_any_server() {
        for is_billing_enabled in [true, false] {
            assert_eq!(
                account_refusal(
                    "someone@blocked-mail.test",
                    is_billing_enabled,
                    Some("blocked-mail.test")
                ),
                Some(BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE)
            );
            assert_eq!(
                account_refusal(
                    "someone@example.com",
                    is_billing_enabled,
                    Some("blocked-mail.test")
                ),
                None
            );
            assert_eq!(
                account_refusal("someone@example.com", is_billing_enabled, None),
                None
            );
        }
    }

    #[test]
    fn many_domains_are_read_in_a_time_in_line_with_their_number() {
        let domains: Vec<String> = (0..300_000).map(|n| format!("mail-{n}.test")).collect();
        let list = format!("{} {}", domains.join("\n"), domains[0]);
        assert_eq!(parse(Some(&list)), domains);
    }
}
