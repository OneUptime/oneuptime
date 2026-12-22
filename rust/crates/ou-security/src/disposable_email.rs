//! ONEUPTIME CLOUD MAKES NO ACCOUNT AT A DISPOSABLE EMAIL SERVICE.
//!
//! An account on OneUptime Cloud can start a project, and a project can run
//! monitors, workflows, runbooks and data checks that reach out to addresses
//! its members choose. Somebody abusing that needs a stream of fresh
//! accounts, and a disposable inbox (Guerrilla Mail, euploading.com and the
//! thousands like them) gives them one for nothing: a new address a request,
//! whose verification link they read from the inbox's own API. In December
//! 2026 one person signed up again and again that way, minutes after each
//! account was removed, and used the trial projects they made for abuse.
//!
//! So, on OneUptime Cloud (billing turned on), an address whose domain is a
//! known disposable email service makes no account: not by signing up with a
//! password (`ou-auth`'s `/signup`), not by signing in with Google or
//! Microsoft for the first time, and an account's address is not changed to
//! one (`ou-model-hooks`' User email change). A self-hosted server makes its
//! own rules about who signs up, and is left as it was.
//!
//! [`disposable_email_domains.txt`](./disposable_email_domains.txt) is the
//! disposable-email-domains project's blocklist (CC0 1.0), with the domains
//! that abuse used kept in it. A subdomain of a listed domain is that service
//! too (`anything.guerrillamail.com`). Release 18.7.x keeps the same list for
//! Node (`Common/Server/Utils/DisposableEmailDomain`).
//!
//! The refusal says nothing about accounts: it is the same for every address
//! at the domain, whether one has an account or not, and is given before any
//! account is looked up.

use std::collections::HashSet;
use std::sync::LazyLock;

/// What OneUptime Cloud tells an address at a disposable email service when
/// it signs up, signs in with Google or Microsoft for the first time, or is
/// given to an account (`DISPOSABLE_EMAIL_SIGN_UP_MESSAGE`).
pub const DISPOSABLE_EMAIL_SIGN_UP_MESSAGE: &str = "OneUptime does not accept email addresses from disposable or temporary email services. Use your work or personal email address instead.";

/// The title of the page a Google or Microsoft sign-in shows it on.
pub const DISPOSABLE_EMAIL_SIGN_IN_TITLE: &str = "Use a different email address.";

/// One lower-case domain a line; `#` starts a comment line.
const DOMAIN_LIST: &str = include_str!("disposable_email_domains.txt");

static DISPOSABLE_EMAIL_DOMAINS: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| listed_domains().collect());

/// The domains the list holds, in its order.
pub fn listed_domains() -> impl Iterator<Item = &'static str> {
    DOMAIN_LIST
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

/// The domain of an address, lower case, without a trailing dot: what
/// follows its last `@`. `None` when there is none.
pub fn domain_of(email: &str) -> Option<String> {
    let address = email.trim().to_lowercase();
    let at = address.rfind('@')?;
    let domain = address
        .get(at + 1..)?
        .trim()
        .trim_end_matches('.')
        .to_string();
    (!domain.is_empty()).then_some(domain)
}

/// Whether the address's domain, or a domain it is a subdomain of, is a
/// known disposable email service. A top-level domain on its own is never
/// one.
pub fn is_disposable(email: &str) -> bool {
    let Some(domain) = domain_of(email) else {
        return false;
    };
    let labels: Vec<&str> = domain.split('.').collect();
    (0..labels.len().saturating_sub(1)).any(|start| {
        labels
            .get(start..)
            .is_some_and(|rest| DISPOSABLE_EMAIL_DOMAINS.contains(rest.join(".").as_str()))
    })
}

/// Whether a server refuses an account at the address: OneUptime Cloud
/// (`is_billing_enabled`) only.
pub fn is_refused_for_account(email: &str, is_billing_enabled: bool) -> bool {
    is_billing_enabled && is_disposable(email)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_domains_the_december_2026_sign_ups_used() {
        assert!(is_disposable("someone@euploading.com"));
        assert!(is_disposable("someone@guerrillamailblock.com"));
        assert!(is_disposable("someone@sharklasers.com"));
    }

    #[test]
    fn knows_the_well_known_disposable_inbox_services() {
        for domain in [
            "mailinator.com",
            "yopmail.com",
            "10minutemail.com",
            "temp-mail.org",
            "grr.la",
        ] {
            assert!(is_disposable(&format!("someone@{domain}")), "{domain}");
        }
    }

    #[test]
    fn reads_the_domain_in_any_case_with_spaces_around_it_or_a_trailing_dot() {
        assert!(is_disposable("Someone@EUPLOADING.COM"));
        assert!(is_disposable("  someone@euploading.com  "));
        assert!(is_disposable("someone@euploading.com."));
    }

    #[test]
    fn takes_a_subdomain_of_a_listed_domain_for_that_service() {
        assert!(is_disposable("someone@mail.guerrillamail.com"));
        assert!(is_disposable("someone@a.b.euploading.com"));
    }

    #[test]
    fn reads_the_domain_after_the_last_at() {
        assert!(is_disposable("\"a@gmail.com\"@euploading.com"));
        assert!(!is_disposable("\"a@euploading.com\"@gmail.com"));
    }

    #[test]
    fn does_not_take_a_domain_that_only_ends_in_a_listed_domains_text_or_holds_it() {
        assert!(!is_disposable("someone@not-sharklasers.com"));
        assert!(!is_disposable("someone@euploading.com.example.org"));
    }

    #[test]
    fn leaves_everyday_and_work_domains_alone() {
        for domain in [
            "gmail.com",
            "googlemail.com",
            "outlook.com",
            "hotmail.com",
            "yahoo.com",
            "icloud.com",
            "proton.me",
            "protonmail.com",
            "fastmail.com",
            "oneuptime.com",
            "example.com",
            "searchatlas.com",
        ] {
            assert!(!is_disposable(&format!("someone@{domain}")), "{domain}");
        }
    }

    #[test]
    fn never_takes_a_top_level_domain_on_its_own_or_a_value_with_no_domain() {
        assert!(!is_disposable("someone@com"));
        assert!(!is_disposable("someone@"));
        assert!(!is_disposable("euploading.com"));
        assert!(!is_disposable(""));
    }

    #[test]
    fn the_domain_of_an_address_is_lower_case_after_the_last_at_without_trailing_dots() {
        assert_eq!(
            domain_of("A@Mail.Example.COM.."),
            Some("mail.example.com".to_string())
        );
        assert_eq!(domain_of("no-at-sign"), None);
        assert_eq!(domain_of("someone@"), None);
    }

    #[test]
    fn only_oneuptime_cloud_refuses_an_account_at_one() {
        assert!(is_refused_for_account("someone@euploading.com", true));
        assert!(!is_refused_for_account("someone@gmail.com", true));
        assert!(!is_refused_for_account("someone@euploading.com", false));
    }

    #[test]
    fn the_list_holds_thousands_of_lower_case_domains_sorted_and_once() {
        let domains: Vec<&str> = listed_domains().collect();
        assert!(domains.len() > 10_000, "{}", domains.len());
        let is_label = |label: &str| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        };
        for domain in &domains {
            let labels: Vec<&str> = domain.split('.').collect();
            assert!(labels.len() >= 2, "{domain}");
            assert!(labels.iter().all(|label| is_label(label)), "{domain}");
        }
        let mut sorted = domains.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, domains);
    }

    #[test]
    fn the_list_holds_the_domains_the_december_2026_sign_ups_used() {
        let domains: HashSet<&str> = listed_domains().collect();
        assert!(domains.contains("euploading.com"));
        assert!(domains.contains("guerrillamailblock.com"));
    }

    #[test]
    fn the_list_holds_no_everyday_email_provider_and_no_domain_of_oneuptimes() {
        let domains: HashSet<&str> = listed_domains().collect();
        for domain in [
            "gmail.com",
            "googlemail.com",
            "outlook.com",
            "hotmail.com",
            "live.com",
            "msn.com",
            "yahoo.com",
            "aol.com",
            "icloud.com",
            "me.com",
            "proton.me",
            "protonmail.com",
            "fastmail.com",
            "zoho.com",
            "gmx.com",
            "yandex.com",
            "mail.ru",
            "qq.com",
            "163.com",
            "oneuptime.com",
            "example.com",
            "example.org",
        ] {
            assert!(!domains.contains(domain), "{domain}");
        }
    }
}
