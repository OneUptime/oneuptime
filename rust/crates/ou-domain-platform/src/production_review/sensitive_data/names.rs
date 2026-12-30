//! What a name in code says it holds (Node's
//! `ProductionReview/SensitiveData/SensitiveDataNames.ts` at `9d77202ce4e`).
//!
//! Data Security's catalog names each kind of data by the field names that hint at it: a column
//! `customer_email` holds an email address. Code is full of names that only look like that -
//! `emailTemplate`, `passwordPolicy`, `tokenCount`, `isEmailVerified` - so a name in code is
//! read stricter than a column's:
//!
//! - its head names the data: the hint's words come last, or followed only by words that keep
//!   it the same thing (`emailAddress`, `phoneNumber`, `passwordPlain`, `ssnValue`);
//! - nothing before it says it was changed or is about it rather than it: `hashedPassword`,
//!   `maskedEmail`, `hasEmail`, `isPasswordSet`, `numEmails`;
//! - a hint too short or too common in code to mean the data is left out of code alone
//!   ([`CODE_AMBIGUOUS_HINTS`]), though Data Security still reads it in a store;
//! - only kinds a leak of which is worth a point: every Restricted kind, and the Confidential
//!   kinds that are personal data people regret logging ([`CODE_CONFIDENTIAL_TYPE_IDS`]).
//!
//! And a few names of secrets code uses that a store's field rarely does: a `token`, a
//! `refreshToken`, `credentials`, a `cookie`. The project's own data types are read by their
//! own hints, the same way. Pure: the catalog and the project's types are all it reads.

use std::sync::LazyLock;

use ou_data_classifier::data_type_catalog::{DataTypeInfo, DATA_TYPE_CATALOG};
use ou_data_classifier::field_name_hints::{field_name_words, split_field_name};
use ou_data_classifier::js::JsString;

use crate::data_security::risk::Sensitivity;

/// The category of passwords, keys and tokens (`DataCategory.SecretsAndCredentials`).
pub const SECRETS_AND_CREDENTIALS: &str = "Secrets and credentials";

/// A kind of data a name points at (`NamedDataType`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedDataType {
    /// A built-in type's id, or "custom:<row id>" for one of the project's.
    pub id: String,
    pub name: String,
    pub sensitivity: Sensitivity,
    pub category: Option<String>,
}

/// One of the project's own data types, as the rules read it (`ProjectDataTypeHints`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDataTypeHints {
    pub id: String,
    pub name: String,
    pub sensitivity: Sensitivity,
    pub category: Option<String>,
    pub name_hints: Vec<String>,
}

/// The Confidential kinds a name in code is a point for (`CODE_CONFIDENTIAL_TYPE_IDS`): personal
/// data that says who someone is and how to reach them.
pub const CODE_CONFIDENTIAL_TYPE_IDS: &[&str] = &[
    "email-address",
    "phone-number",
    "person-name",
    "postal-address",
    "date-of-birth",
];

/// Hints that, in code, name something else as often as the data (`CODE_AMBIGUOUS_HINTS`).
/// Matched as the hint is written in the catalog.
pub const CODE_AMBIGUOUS_HINTS: &[&str] = &[
    // Contact and identity.
    "cell",
    "tel",
    "mobile",
    "address",
    "addr",
    "fname",
    "lname",
    // Government ids that are words, or a framework's names.
    "run",
    "rut",
    "sin",
    "cf",
    "pan",
    "inn",
    "nie",
    "nik",
    "fin",
    "rfc",
    "cnp",
    "egn",
    "oib",
    "cpr",
    "pps",
    "eid",
    "avs",
    "ird",
    "secu",
    "rrn",
    "id number",
    "id card",
    "resident id",
    "citizen id",
    "license number",
    "licence number",
    // One country's id by its hint, though every country has one.
    "tax id",
    "national id",
    "national number",
    // Financial.
    "account number",
    "acct number",
    "acct no",
    "security code",
    "expiry",
    "expiration",
    "wallet",
    // Health.
    "member id",
    "subscriber id",
    "policy number",
    "dx",
    "icd",
    "diagnosis",
    "condition",
    "treatment",
    "symptom",
    "symptoms",
    "disease",
    "medication",
    "prescription",
    "allergy",
    "allergies",
    "disability",
    "pregnancy",
    // Special categories, named after common words.
    "race",
    "religious",
    "faith",
    "belief",
    "orientation",
    "political",
    "union member",
    "iris",
    "retina",
    "snp",
    "genetic",
    "fingerprint",
    "conviction",
    "convictions",
    "offence",
    "offense",
];

/// Names of secrets code uses, as the catalog's generic secret.
const CODE_SECRET_HINTS: &[&str] = &[
    "token",
    "refresh token",
    "session token",
    "bearer token",
    "reset token",
    "csrf token",
    "api token",
    "credentials",
    "credential",
    "passphrase",
    "pass phrase",
    "passcode",
    "otp",
    "one time password",
    "recovery code",
    "recovery codes",
    "backup codes",
    "mfa secret",
    "totp secret",
    "signing key",
    "secret key",
    "encryption key",
    "master key",
    "cookie",
    "cookies",
    "session cookie",
];

const GENERIC_SECRET_TYPE_ID: &str = "generic-secret";

/// More names of a card's security code, a column name's as much as code's.
const CODE_CARD_SECURITY_CODE_HINTS: &[&str] = &["card security code", "cvv2"];

const CARD_SECURITY_CODE_TYPE_ID: &str = "card-verification-code";

/// Words that may follow a hint and leave it naming the same data.
const SAME_THING_AFTER: &[&str] = &[
    "value",
    "values",
    "val",
    "raw",
    "plain",
    "plaintext",
    "clear",
    "cleartext",
    "text",
    "str",
    "string",
    "input",
    "param",
    "field",
    "number",
    "num",
    "no",
    "nr",
    "list",
    "arr",
    "array",
    "data",
    "header",
    "headers",
];

/// Words before a hint that make the name about something else: the data changed into
/// something that is no longer it, a question about it, or a count of it.
const SOMETHING_ELSE_BEFORE: &[&str] = &[
    "hash",
    "hashed",
    "sha",
    "sha1",
    "sha256",
    "sha512",
    "md5",
    "hmac",
    "digest",
    "encrypted",
    "enc",
    "crypted",
    "bcrypt",
    "scrypt",
    "argon",
    "argon2",
    "pbkdf2",
    "masked",
    "redacted",
    "obfuscated",
    "anonymized",
    "anonymised",
    "pseudonymized",
    "pseudonymised",
    "tokenized",
    "tokenised",
    "salted",
    "salt",
    "has",
    "is",
    "should",
    "can",
    "needs",
    "need",
    "require",
    "requires",
    "required",
    "valid",
    "invalid",
    "num",
    "count",
    "total",
    "max",
    "min",
    "no",
];

/// Words before a lone "token" that make it no secret.
const TOKEN_NOT_SECRET_BEFORE: &[&str] = &[
    "page",
    "next",
    "prev",
    "previous",
    "continuation",
    "cancel",
    "cancellation",
    "sync",
    "resume",
    "pagination",
    "cursor",
    "prompt",
    "completion",
    "input",
    "output",
    "design",
    "lexer",
    "parse",
    "parser",
    "css",
    "stop",
    "special",
    "padding",
    "pad",
    "eos",
    "bos",
    "unk",
    "start",
    "end",
    "first",
    "last",
    "word",
    "chunk",
    "stream",
    "usage",
    "budget",
    "limit",
];

/// What several kinds of a category one hint names are called together.
fn category_group_name(category: &str) -> Option<&'static str> {
    Some(match category {
        "Contact and identity" => "Personal identifier",
        "Government ID" => "Government ID",
        "Financial" => "Financial account number",
        "Health" => "Health record number",
        SECRETS_AND_CREDENTIALS => "Secret",
        "Special category" => "Special category data",
        "Business confidential" => "Confidential document",
        _ => return None,
    })
}

/// The longest name read: longer is a sentence, not a name.
const MAX_NAME_LENGTH: usize = 120;

#[derive(Debug, Clone)]
struct CompiledHint {
    named: NamedDataType,
    words: Vec<String>,
    /// A lone "token" is a secret only under its own rule.
    is_lone_token: bool,
}

fn to_named_type(info: &DataTypeInfo) -> NamedDataType {
    NamedDataType {
        id: info.id.to_string(),
        name: info.name.to_string(),
        sensitivity: Sensitivity::parse(info.sensitivity).unwrap_or_default(),
        category: Some(info.category.to_string()),
    }
}

/// `isCodeLeakType`: whether a built-in kind of data makes a point when code names it.
pub fn is_code_leak_type(info: &DataTypeInfo) -> bool {
    match Sensitivity::parse(info.sensitivity) {
        Some(Sensitivity::Restricted) => true,
        Some(Sensitivity::Confidential) => CODE_CONFIDENTIAL_TYPE_IDS.contains(&info.id),
        _ => false,
    }
}

fn words_of_hint(hint: &str) -> Vec<String> {
    hint.split(' ').map(str::to_string).collect()
}

static BUILT_IN_HINTS: LazyLock<Vec<CompiledHint>> = LazyLock::new(|| {
    let mut hints = Vec::new();
    for info in DATA_TYPE_CATALOG
        .iter()
        .filter(|info| is_code_leak_type(info))
    {
        for hint in info.name_hints {
            if CODE_AMBIGUOUS_HINTS.contains(hint) {
                continue;
            }
            hints.push(CompiledHint {
                named: to_named_type(info),
                words: words_of_hint(hint),
                is_lone_token: false,
            });
        }
    }
    if let Some(generic_secret) = DATA_TYPE_CATALOG
        .iter()
        .find(|info| info.id == GENERIC_SECRET_TYPE_ID)
    {
        for hint in CODE_SECRET_HINTS {
            hints.push(CompiledHint {
                named: to_named_type(generic_secret),
                words: words_of_hint(hint),
                is_lone_token: *hint == "token",
            });
        }
    }
    if let Some(card_security_code) = DATA_TYPE_CATALOG
        .iter()
        .find(|info| info.id == CARD_SECURITY_CODE_TYPE_ID)
    {
        for hint in CODE_CARD_SECURITY_CODE_HINTS {
            hints.push(CompiledHint {
                named: to_named_type(card_security_code),
                words: words_of_hint(hint),
                is_lone_token: false,
            });
        }
    }
    hints
});

/// Whether `word` is `hint_word`, or its plural.
fn is_word_or_plural(word: &str, hint_word: &str, allows_plural: bool) -> bool {
    if word == hint_word {
        return true;
    }
    allows_plural
        && !hint_word.ends_with('s')
        && (word == format!("{hint_word}s") || word == format!("{hint_word}es"))
}

/// `isHeadOf`: whether `hint` is the head of `words` - its words in order, the last of them
/// perhaps a plural, followed only by words that keep it the same thing, with nothing before it
/// that makes it something else.
pub fn is_head_of(words: &[String], hint: &[impl AsRef<str>], allows_plural: bool) -> bool {
    if hint.is_empty() || hint.len() > words.len() {
        return false;
    }
    for start in 0..=words.len() - hint.len() {
        let is_run = hint.iter().enumerate().all(|(offset, hint_word)| {
            let word = words[start + offset].as_str();
            if offset == hint.len() - 1 {
                is_word_or_plural(word, hint_word.as_ref(), allows_plural)
            } else {
                word == hint_word.as_ref()
            }
        });
        if !is_run {
            continue;
        }
        let before = &words[..start];
        let after = &words[start + hint.len()..];
        if after
            .iter()
            .all(|word| SAME_THING_AFTER.contains(&word.as_str()))
            && !before
                .iter()
                .any(|word| SOMETHING_ELSE_BEFORE.contains(&word.as_str()))
        {
            return true;
        }
    }
    false
}

/// `isSecretToken`: a lone "token" names a secret - the last word, and no page or count of one.
fn is_secret_token(words: &[String]) -> bool {
    let Some((last, before)) = words.split_last() else {
        return false;
    };
    last == "token"
        && !before.iter().any(|word| {
            TOKEN_NOT_SECRET_BEFORE.contains(&word.as_str())
                || SOMETHING_ELSE_BEFORE.contains(&word.as_str())
        })
}

/// The kinds of data a name points at, the most sensitive first - none for most names
/// (`SensitiveNameMatcher`). Reads the catalog's hints and the project's own.
#[derive(Debug, Clone, Default)]
pub struct SensitiveNameMatcher {
    project_hints: Vec<CompiledHint>,
}

impl SensitiveNameMatcher {
    pub fn new(project_types: &[ProjectDataTypeHints]) -> Self {
        let mut project_hints = Vec::new();
        for project_type in project_types {
            if !matches!(
                project_type.sensitivity,
                Sensitivity::Restricted | Sensitivity::Confidential
            ) {
                continue;
            }
            for hint in &project_type.name_hints {
                let words = split_field_name(JsString::from(hint.as_str()).as_js());
                if words.is_empty() {
                    continue;
                }
                project_hints.push(CompiledHint {
                    named: NamedDataType {
                        id: project_type.id.clone(),
                        name: project_type.name.clone(),
                        sensitivity: project_type.sensitivity,
                        category: project_type
                            .category
                            .clone()
                            .filter(|category| !category.is_empty()),
                    },
                    words,
                    is_lone_token: false,
                });
            }
        }
        Self { project_hints }
    }

    /// `wordsOf`: the words a name is read as - its last part, as the field-name hints read one.
    pub fn words_of(name: &str) -> Vec<String> {
        let name = JsString::from(name);
        if name.as_js().is_empty() || name.as_js().len() > MAX_NAME_LENGTH {
            return Vec::new();
        }
        field_name_words(name.as_js())
    }

    /// `match`: the kinds of data `name` points at, the most sensitive first.
    pub fn match_name(&self, name: &str) -> Vec<NamedDataType> {
        let words = Self::words_of(name);
        if words.is_empty() {
            return Vec::new();
        }
        // The kinds each hint that matched points at, by the hint's words, in the order found.
        let mut by_hint: Vec<(String, Vec<NamedDataType>)> = Vec::new();
        for hint in self.project_hints.iter().chain(BUILT_IN_HINTS.iter()) {
            let is_match = if hint.is_lone_token {
                is_secret_token(&words)
            } else {
                is_head_of(&words, &hint.words, true)
            };
            if !is_match {
                continue;
            }
            let key = hint.words.join(" ");
            let at = match by_hint.iter().position(|(known, _)| *known == key) {
                Some(at) => at,
                None => {
                    by_hint.push((key, Vec::new()));
                    by_hint.len() - 1
                }
            };
            let types = &mut by_hint[at].1;
            if !types.iter().any(|known| known.id == hint.named.id) {
                types.push(hint.named.clone());
            }
        }
        let mut found: Vec<NamedDataType> = Vec::new();
        let mut has_secret = false;
        for (_, types) in &by_hint {
            let Some(named) = Self::one_name_for(types) else {
                continue;
            };
            let is_secret = named.category.as_deref() == Some(SECRETS_AND_CREDENTIALS);
            // A name of a secret is one secret, however many hints name it.
            if found.iter().any(|known| known.id == named.id) || (is_secret && has_secret) {
                continue;
            }
            has_secret = has_secret || is_secret;
            found.push(named);
        }
        found.sort_by_key(|a| std::cmp::Reverse(a.sensitivity));
        found
    }

    /// `oneNameFor`: the kind one hint names. A hint several kinds of one category share names
    /// none of them: the point is named by what they are together, as sensitive as the most
    /// sensitive of them.
    fn one_name_for(types: &[NamedDataType]) -> Option<NamedDataType> {
        let first = types.first()?;
        if types.len() == 1 {
            return Some(first.clone());
        }
        let category_of = |named: &NamedDataType| named.category.clone().unwrap_or_default();
        let first_category = category_of(first);
        if types
            .iter()
            .any(|named| category_of(named) != first_category)
            || first_category.is_empty()
        {
            return Some(first.clone());
        }
        Some(NamedDataType {
            id: first.id.clone(),
            name: category_group_name(&first_category)
                .map_or_else(|| first.name.clone(), str::to_string),
            sensitivity: highest_sensitivity(types),
            category: first.category.clone(),
        })
    }
}

/// `highestSensitivity`: the most sensitive of the kinds a point names.
pub fn highest_sensitivity(types: &[NamedDataType]) -> Sensitivity {
    types
        .iter()
        .map(|named| named.sensitivity)
        .fold(Sensitivity::Public, Sensitivity::max)
}

/// `isAnySecret`: whether one of the kinds is a secret - a password, a key, a token.
pub fn is_any_secret(types: &[NamedDataType]) -> bool {
    types
        .iter()
        .any(|named| named.category.as_deref() == Some(SECRETS_AND_CREDENTIALS))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(found: &[NamedDataType]) -> Vec<&str> {
        found.iter().map(|named| named.id.as_str()).collect()
    }

    #[test]
    fn a_name_whose_head_is_the_data_points_at_it() {
        let matcher = SensitiveNameMatcher::default();
        for name in [
            "email",
            "emailAddress",
            "customer_email",
            "user.email",
            "emails",
            "phoneNumber",
        ] {
            assert!(!matcher.match_name(name).is_empty(), "{name}");
        }
        assert_eq!(ids(&matcher.match_name("ssn")), vec!["us-ssn"]);
    }

    #[test]
    fn a_name_about_the_data_rather_than_it_points_at_nothing() {
        let matcher = SensitiveNameMatcher::default();
        for name in [
            "emailTemplate",
            "isEmailVerified",
            "hashedPassword",
            "maskedEmail",
            "numEmails",
            "passwordLength",
            "tokenCount",
            "nextPageToken",
            "address",
            "ipAddress",
            "",
            &"a".repeat(121),
        ] {
            assert!(matcher.match_name(name).is_empty(), "{name}");
        }
    }

    #[test]
    fn secrets_are_one_secret_however_many_hints_name_them() {
        let matcher = SensitiveNameMatcher::default();
        let found = matcher.match_name("refreshToken");
        assert_eq!(found.len(), 1);
        assert!(is_any_secret(&found));
        assert_eq!(found[0].sensitivity, Sensitivity::Restricted);
        assert_eq!(
            ids(&matcher.match_name("cvv2")),
            vec!["card-verification-code"]
        );
        assert!(!matcher.match_name("password").is_empty());
    }

    #[test]
    fn the_projects_own_types_are_read_by_their_hints_first() {
        let matcher = SensitiveNameMatcher::new(&[
            ProjectDataTypeHints {
                id: "custom:1".to_string(),
                name: "Badge number".to_string(),
                sensitivity: Sensitivity::Confidential,
                category: None,
                name_hints: vec!["badgeNumber".to_string(), String::new()],
            },
            ProjectDataTypeHints {
                id: "custom:2".to_string(),
                name: "Shoe size".to_string(),
                sensitivity: Sensitivity::Internal,
                category: None,
                name_hints: vec!["shoe size".to_string()],
            },
        ]);
        let found = matcher.match_name("employee_badge_number");
        assert_eq!(ids(&found), vec!["custom:1"]);
        assert_eq!(found[0].category, None);
        assert!(matcher.match_name("shoeSize").is_empty());
    }

    #[test]
    fn a_head_may_be_followed_by_words_that_keep_it_the_same() {
        let words = |name: &str| SensitiveNameMatcher::words_of(name);
        assert!(is_head_of(&words("passwordPlain"), &["password"], true));
        assert!(is_head_of(&words("passwords"), &["password"], true));
        assert!(!is_head_of(&words("passwords"), &["password"], false));
        assert!(!is_head_of(&words("passwordPolicy"), &["password"], true));
        assert!(!is_head_of(&words("hashPassword"), &["password"], true));
        assert!(!is_head_of(&words("x"), &[] as &[&str], true));
        assert_eq!(
            highest_sensitivity(&[]),
            Sensitivity::Public,
            "no kind is Public"
        );
    }
}
