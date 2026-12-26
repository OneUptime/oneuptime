//! How the registries write their WHOIS answers: the one place for every word of theirs.
//!
//! A registry that words something in its own way gets a line here, with its ending, and its
//! recorded answers in `tests/fixtures/whois_answers.txt`.
//!
//! A place in an answer is a name (`expires`), a name below a heading (`registrar > name`), or
//! any line without a name below a heading (`registrar >`). Names are in small letters and
//! without the dots that some registries put before the colon.

/// The question in the form a registry wants, by ending. All others are asked for the bare name.
const QUESTIONS: &[(&str, &str)] = &[
    ("com", "DOMAIN {}"),
    ("net", "DOMAIN {}"),
    // Only this way DENIC names the name servers and the last change. `ace`: `xn--` names too.
    ("de", "-T dn,ace {}"),
    ("dk", "--charset=utf-8 --show-handles {}"),
    // In English.
    ("jp", "{}/e"),
    ("no", "-c utf-8 {}"),
];

/// Endings whose registry is IANA itself.
const KEPT_BY_IANA: &[&str] = &["arpa", "int"];

/// Headings that stand on a line of their own without a colon.
pub(super) const HEADINGS_WITHOUT_COLON: &[&str] = &[
    "nameservers", // .dk .it
    "registrar",   // .it
];

/// Headings of what an answer says about the WHOIS server itself, the time of its data for one.
pub(super) const HEADINGS_OF_THE_SERVER: &[&str] = &[
    "whois",        // .lv
    "whois server", // .tr
];

/// Facts that a registry writes as a sentence: the words before the date are the name.
pub(super) const SENTENCES: &[&str] = &[
    "registered on", // .gg .je
];

/// Where an answer names the registrar.
pub(super) const REGISTRAR: &[&str] = &[
    "registrar",
    "registrar >",                   // .aw .gg .je
    "registrar > name",              // .be .ee .eu .lv
    "registrar > organization",      // .it
    "registrar > organization name", // .tr
    "registrar name",                // .ae .cl .il
    "sponsoring registrar",          // .cn .pe
];

/// Where an answer names the registrar's page.
pub(super) const REGISTRAR_URL: &[&str] = &[
    "registrar url",
    "registrar > web",     // .it
    "registrar > website", // .be .eu
    "referral url",        // .ro
];

/// Where an answer says when the domain was registered.
pub(super) const CREATED: &[&str] = &[
    "creation date",
    "created date",
    "created",
    "created on",        // .jp .mx .tr
    "registered",        // .am .at .ax .be .dk .ee .lt .mk .mw
    "registered on",     // .gg .je .md .ro
    "registration time", // .cn
    "domain registration date",
    "record created",    // .hu
    "fecha de registro", // .bo
];

/// Where an answer says when the registration was last changed.
pub(super) const UPDATED: &[&str] = &[
    "updated date",
    "last update",   // .it
    "last updated",  // .jp
    "last modified", // .am .kz
    "modified",      // .ax .nu .se
    "changed",       // .at .de .ee .mk .mw
];

/// Where a registrar says when the registration ends. It goes before the registry's date, which
/// moves on by itself while the registrar has not renewed yet.
pub(super) const EXPIRES_AT_REGISTRAR: &[&str] = &["registrar registration expiration date"];

/// Where a registry says when the registration ends.
pub(super) const EXPIRES: &[&str] = &[
    "registry expiry date",
    "expiry date", // .bd .im
    "expiration date",
    "expiration time", // .cn
    "expire date",     // .it
    "expires",
    "expires date",
    "expires on", // .jp .md .tr
    "paid-till",  // .ru .su
    "renewal date",
    "valid until",          // .sk
    "fecha de vencimiento", // .bo
];

/// Where an answer names the name servers of the domain.
pub(super) const NAME_SERVERS: &[&str] = &[
    "name server",
    "name servers",
    "name servers >", // .edu .eu .gg .je
    "nameservers",
    "nameservers >",             // .be .it
    "nserver",                   // .at .de .ee .ir .lu .lv .mk .mw .nu .ru .se .su
    "name server information >", // .bg
];

/// Where an answer names the state of the domain.
pub(super) const STATUS: &[&str] = &[
    "domain status",
    "domain status >", // .gg .je
    "status",
    "state",               // .nu .ru .se .su
    "registration status", // .bg
    "lock status",         // .jp
];

/// Where an answer says whether the domain is signed. In the answers of .it, `DNSSEC` is about
/// the registrar and stands below `Signed`.
pub(super) const DNSSEC: &[&str] = &[
    "dnssec", "signed", // .it
];

/// States in which nobody holds the domain: small letters and digits only.
const FREE_STATUSES: &[&str] = &[
    "available",        // .be .bg .eu .it .lt
    "free",             // .de
    "invalid",          // .de, a name that it does not register
    "noobjectfound",    // .bf .bi .bj .gh .pe .tc
    "notregistered",    // .pk
    "prohibitedstring", // .bw
    "nomatch",
    "notfound",
    "nonexistent",
];

/// Sentences that say that nobody holds the domain, or that nobody can: small letters, `{}` for
/// the name of the domain, and without signs before and after.
const FREE_SENTENCES: &[&str] = &[
    "domain not found",                                      // .ac .ag .ax .ee .gi .io .me .sh .sk
    "domain {} not found",                                   // .nu .se
    "the domain {} was not found",                           // .im
    "not found",                                             // .gg .je
    "not found: {}",                                         // .ie .nz .sx
    "no found",                                              // .xn--kprw13d
    "no match",                                              // .am .jp
    "no match for {}",                                       // .ge .mo .name
    "no match for domain {}",                                // .com .dz .net
    "no match for domain: {}",                               // .sa
    "no match found",                                        // .th
    "no match found for {}",                                 // .tr
    "nincs talalat / no match",                              // .hu
    "no data found",                                         // .ae .om .qa .us
    "no data found for domain : {}",                         // .mc
    "no matching record",                                    // .cn
    "no record found for {}",                                // .ls
    "no object found",                                       // .tn
    "no such domain",                                        // .lu
    "nothing found",                                         // .at
    "nothing found for this query",                          // .kz
    "no entries found",                                      // .sm
    "no entries found [ no match for ]",                     // .md
    "no entries found for {}",                               // .ua
    "no entries found for domain {}",                        // .st
    "no entries found for query {}",                         // .is
    "no entries found for the selected source",              // .dk
    "no entries found for the selected source(s)",           // .ro .ru .su
    "{}: no entries found",                                  // .cl
    "error: no entries found",                               // .hr
    "error:101: no entries found",                           // .cz .ir .mk .ve
    "error:102: invalid domain name",                        // .rs
    "error:103: domain is not registered",                   // .rs
    "el dominio no se encuentra registrado en nic argentina", // .ar
    "no information available about domain name {} in the registry nask database", // .pl
    "object does not exist",                                 // .by
    "sorry, but domain: {}, not found in database",          // .uz
    "the domain name you requested was not found in our database", // .edu
    "the requested domain was not found in the registry or registrar’s whois server", // .kr
    "the queried object does not exist: {}",                 // .ws
    "the queried object does not exist: domain not found",   // .co .gl .la .mm
    "the queried object does not exist: no matching objects found", // .cat .tel
    "the queried object does not exist: no object found",    // .ci .do .gn .ma .mr .mz .so
    "no_se_encontro_el_objeto/object_not_found",             // .mx
    "{} is free",                                            // .aw
    "domain {} is available for purchase",                   // .tm
    "domain {} is available for registration",               // .my .online
    "the domain has not been registered",                    // .hk
    "this name is not available for registration",           // .dm .gi .in .mr
    "error message: the domain name requested has usage restrictions applied to it. please see your registrar for more details", // .nz
    "this domain is reserved. as this term may infringe",    // .mc
    "this query returned 0 objects",                         // .arpa .int
];

/// What to send to the registry of `domain` to be told about it.
pub(super) fn question(domain: &str) -> String {
    let ending = domain.rsplit('.').next().unwrap_or_default();
    QUESTIONS.iter().find(|(of, _)| *of == ending).map_or_else(
        || domain.to_string(),
        |(_, form)| form.replace("{}", domain),
    )
}

/// Whether IANA's server is the one that knows `domain`.
pub(super) fn is_kept_by_iana(domain: &str) -> bool {
    KEPT_BY_IANA.contains(&domain.rsplit('.').next().unwrap_or_default())
}

/// The ending of `domain`, when IANA's `answer` knows it and names no WHOIS server for it, or
/// knows no such ending. `None` for an answer that says neither, such as a refusal.
pub(super) fn ending_without_server<'a>(domain: &'a str, answer: &str) -> Option<&'a str> {
    let mut lines = answer.lines();
    if lines.any(|line| line.starts_with("domain:") || line.contains("returned 0 objects")) {
        return domain.rsplit('.').next();
    }
    None
}

/// Whether `status` says that nobody holds the domain. It is compared as a whole: the
/// `NOT AVAILABLE` of .be is a domain that is taken.
pub(super) fn is_free_status(status: &str) -> bool {
    let bare: String = status
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    FREE_STATUSES.contains(&bare.as_str())
}

/// The sentence of `text` that says that nobody holds `domain`, a comment included.
pub(super) fn free_sentence<'a>(domain: &str, text: &'a str) -> Option<&'a str> {
    text.lines()
        .map(|line| line.trim_matches(|c: char| c.is_whitespace() || "%#>*!.:".contains(c)))
        .find(|sentence| {
            let general = sentence
                .to_lowercase()
                .replace(['"', '\''], "")
                .replace(domain, "{}");
            FREE_SENTENCES.contains(&general.as_str())
        })
}
