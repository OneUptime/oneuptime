//! The setup key of a one-time code secret, or its `otpauth://` link, read as an authenticator
//! app reads them (`Utils/Totp/TotpSecret.ts`): by the save, which refuses what no code can be
//! made from, and by the check, which hands the probe what the codes are made from.

use serde::{Deserialize, Serialize};
use std::fmt;
use url::form_urlencoded;

/// The shortest keys that sites hand out have 80 bits. A shorter one was not copied whole
/// (`TOTP_MIN_SECRET_LENGTH`).
const SHORTEST_KEY: usize = 16;
/// The shortest key that is still read once it is stored.
const SHORTEST_STORED_KEY: usize = 8;
const LONGEST_KEY: usize = 512;
/// What a value may have in all: a link with a long name of its account fits
/// (`TOTP_MAX_INPUT_LENGTH`).
const LONGEST_VALUE: usize = 8192;
const LONGEST_PERIOD: u32 = 3600;
const ALGORITHMS: [&str; 3] = ["SHA1", "SHA256", "SHA512"];
/// How many characters that no key has a refusal names.
const MOST_NAMED_CHARACTERS: usize = 5;

const NO_KEY: &str = "Enter the setup key or the otpauth:// link from the site's two-factor setup.";
const EXPORT_LINK: &str = "This is an authenticator app's export link, which can hold several accounts. Paste the account's own otpauth://totp/ link or its setup key instead.";
const COUNTER_LINK: &str = "This link is for counter-based codes (HOTP). A monitor needs a time-based link, which starts with otpauth://totp/.";
const UNREADABLE_LINK: &str = "This otpauth:// link cannot be read. Paste the whole link, which starts with otpauth://totp/, or only the setup key.";
const LINK_WITHOUT_KEY: &str =
    "This link has no secret in it. Paste the whole otpauth://totp/ link, or only the setup key.";

/// What the codes of a secret are made from, as a probe gets it (`TotpParameters`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TotpParameters {
    pub secret: String,
    pub algorithm: String,
    pub digits: u32,
    #[serde(rename = "periodInSeconds", alias = "period")]
    pub period: u32,
}

impl fmt::Debug for TotpParameters {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TotpParameters")
            .field("algorithm", &self.algorithm)
            .field("digits", &self.digits)
            .field("period", &self.period)
            .finish_non_exhaustive()
    }
}

impl TotpParameters {
    /// The one form a secret is stored in, whatever was typed (`writeStoredTotpSecret`).
    pub fn stored(&self) -> String {
        format!(
            "otpauth://totp/OneUptime?secret={}&algorithm={}&digits={}&period={}",
            self.secret, self.algorithm, self.digits, self.period
        )
    }
}

/// Reads a setup key or a link that somebody enters, or says what is wrong with it
/// (`readTotpSecret`).
pub fn read_totp_secret(typed: &str) -> Result<TotpParameters, String> {
    read(typed, SHORTEST_KEY)
}

/// Reads what is stored: a key or link, a short key too, or the parameters as JSON.
pub fn read_stored_totp_secret(stored: &str) -> Option<TotpParameters> {
    let stored = stored.trim();
    if let Ok(parameters) = serde_json::from_str::<TotpParameters>(stored) {
        return Some(TotpParameters {
            secret: read_key(&parameters.secret, SHORTEST_STORED_KEY, NO_KEY).ok()?,
            algorithm: read_algorithm(Some(parameters.algorithm)).ok()?,
            digits: read_digits(Some(parameters.digits.to_string())).ok()?,
            period: read_period(Some(parameters.period.to_string())).ok()?,
        });
    }
    read(stored, SHORTEST_STORED_KEY).ok()
}

fn read(value: &str, shortest: usize) -> Result<TotpParameters, String> {
    let text = value.trim();
    if text.is_empty() {
        return Err(NO_KEY.to_string());
    }
    if text.encode_utf16().count() > LONGEST_VALUE {
        return Err(too_long());
    }
    let small = text.to_ascii_lowercase();
    if small.starts_with("otpauth-migration:") {
        return Err(EXPORT_LINK.to_string());
    }
    if small.starts_with("otpauth:") {
        return read_link(text, shortest);
    }
    Ok(TotpParameters {
        secret: read_key(text, shortest, NO_KEY)?,
        algorithm: read_algorithm(None)?,
        digits: read_digits(None)?,
        period: read_period(None)?,
    })
}

/// `otpauth://TYPE/ACCOUNT?PARAMETERS`. The name of the account is not looked at (`readLink`).
fn read_link(link: &str, shortest: usize) -> Result<TotpParameters, String> {
    const SCHEME: &str = "otpauth://";
    let rest = match link.split_at_checked(SCHEME.len()) {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case(SCHEME) => rest,
        _ => return Err(UNREADABLE_LINK.to_string()),
    };
    let rest = rest.split('#').next().unwrap_or_default();
    let (account, parameters) = rest.split_once('?').unwrap_or((rest, ""));
    let kind = account.split('/').next().unwrap_or_default();
    if kind.eq_ignore_ascii_case("hotp") {
        return Err(COUNTER_LINK.to_string());
    }
    if !kind.eq_ignore_ascii_case("totp") {
        return Err(UNREADABLE_LINK.to_string());
    }
    // The first of its name, as every app reads a link. An empty one counts as left out.
    let parameter = |name: &str| {
        form_urlencoded::parse(parameters.as_bytes())
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let key = parameter("secret").unwrap_or_default();
    Ok(TotpParameters {
        secret: read_key(&key, shortest, LINK_WITHOUT_KEY)?,
        algorithm: read_algorithm(parameter("algorithm"))?,
        digits: read_digits(parameter("digits"))?,
        period: read_period(parameter("period"))?,
    })
}

/// A key in capitals, without the spaces and hyphens it is shown with and without padding, or
/// what is wrong with it: `none` when there is none (`readSecret`).
fn read_key(typed: &str, shortest: usize, none: &str) -> Result<String, String> {
    let mut key = typed.to_uppercase();
    key.retain(|c| !c.is_whitespace() && !matches!(c, '-' | '\u{feff}'));
    let key = key.trim_end_matches('=');
    if key.is_empty() {
        return Err(none.to_string());
    }
    let mut strange: Vec<char> = Vec::new();
    for c in key.chars() {
        if !matches!(c, 'A'..='Z' | '2'..='7') && !strange.contains(&c) {
            strange.push(c);
        }
    }
    if !strange.is_empty() {
        let named: Vec<String> = strange
            .iter()
            .take(MOST_NAMED_CHARACTERS)
            .map(char::to_string)
            .collect();
        return Err(format!("A setup key has only the letters A to Z and the digits 2 to 7, and this one has {}. Check for a 0 that should be an O, or a 1 or 8 that should be an I or a B.", named.join(", ")));
    }
    if key.len() < shortest {
        return Err(format!("This setup key is too short: a setup key has at least {SHORTEST_KEY} characters. Check that you copied all of it."));
    }
    if key.len() > LONGEST_KEY {
        return Err(too_long());
    }
    Ok(key.to_string())
}

fn too_long() -> String {
    format!("This setup key is longer than {LONGEST_KEY} characters, longer than any site's. Check that you pasted only the key.")
}

/// "SHA256", "sha256" and "SHA-256" are one algorithm (`readAlgorithm`).
fn read_algorithm(named: Option<String>) -> Result<String, String> {
    let Some(named) = named else {
        return Ok(ALGORITHMS[0].to_string());
    };
    let plain = named.to_uppercase().replace('-', "");
    if ALGORITHMS.contains(&plain.as_str()) {
        return Ok(plain);
    }
    Err(format!("This link asks for the {named} algorithm. A monitor can make codes with SHA1, SHA256 or SHA512."))
}

fn read_digits(written: Option<String>) -> Result<u32, String> {
    let Some(written) = written else {
        return Ok(6);
    };
    whole_number(&written)
        .filter(|digits| matches!(digits, 6 | 8))
        .ok_or_else(|| format!("This link asks for codes of {written} digits. A monitor can make codes of 6 or 8 digits."))
}

fn read_period(written: Option<String>) -> Result<u32, String> {
    let Some(written) = written else {
        return Ok(30);
    };
    whole_number(&written)
        .filter(|period| (1..=LONGEST_PERIOD).contains(period))
        .ok_or_else(|| format!("This link asks for a new code every {written} seconds. The period must be a whole number of seconds from 1 to {LONGEST_PERIOD}."))
}

/// A number of nothing but digits: no sign, no fraction (`readWholeNumber`).
fn whole_number(written: &str) -> Option<u32> {
    let is_digits = written.bytes().all(|byte| byte.is_ascii_digit());
    written.parse().ok().filter(|_| is_digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "JBSWY3DPEHPK3PXP";

    fn parameters(algorithm: &str, digits: u32, period: u32) -> TotpParameters {
        TotpParameters {
            secret: KEY.to_string(),
            algorithm: algorithm.to_string(),
            digits,
            period,
        }
    }

    #[test]
    fn a_key_and_a_link_are_read_as_an_app_reads_them() {
        for (typed, read) in [
            (KEY, parameters("SHA1", 6, 30)),
            (" jbsw-y3dp ehpk 3pxp=== ", parameters("SHA1", 6, 30)),
            (
                "otpauth://totp/ACME:jane?secret=JBSWY3DPEHPK3PXP&issuer=ACME",
                parameters("SHA1", 6, 30),
            ),
            (
                "otpauth://totp/ACME?secret=JBSWY3DPEHPK3PXP&algorithm=sha-256&digits=8&period=60",
                parameters("SHA256", 8, 60),
            ),
            (
                "OTPAUTH://TOTP/ACME?secret=jbsw%20y3dp+ehpk%203pxp&algorithm=&digits=&period=#x",
                parameters("SHA1", 6, 30),
            ),
            (
                "otpauth://totp?period=3600&algorithm=SHA512&secret=JBSWY3DPEHPK3PXP&secret=AAAA",
                parameters("SHA512", 6, 3600),
            ),
        ] {
            assert_eq!(read_totp_secret(typed), Ok(read.clone()), "{typed}");
            assert_eq!(read_stored_totp_secret(&read.stored()), Some(read));
        }
    }

    #[test]
    fn what_no_code_can_be_made_from_is_refused_with_the_reason() {
        let link = |parameters: &str| format!("otpauth://totp/ACME?secret={KEY}&{parameters}");
        for (typed, reason) in [
            ("  ".to_string(), NO_KEY),
            ("==".to_string(), NO_KEY),
            ("JBSWY3DPEHPK3PX".to_string(), "This setup key is too short: a setup key has at least 16 characters. Check that you copied all of it."),
            ("A".repeat(513), "This setup key is longer than 512 characters, longer than any site's. Check that you pasted only the key."),
            ("jbsw y3dp ehpk 3px0 0189".to_string(), "A setup key has only the letters A to Z and the digits 2 to 7, and this one has 0, 1, 8, 9. Check for a 0 that should be an O, or a 1 or 8 that should be an I or a B."),
            ("otpauth-migration://offline?data=CjEK".to_string(), EXPORT_LINK),
            (format!("otpauth://hotp/ACME?secret={KEY}"), COUNTER_LINK),
            (format!("otpauth://steam/ACME?secret={KEY}"), UNREADABLE_LINK),
            (format!("otpauth:totp/ACME?secret={KEY}"), UNREADABLE_LINK),
            ("otpauth://totp/ACME?issuer=ACME".to_string(), LINK_WITHOUT_KEY),
            (link("algorithm=MD5"), "This link asks for the MD5 algorithm. A monitor can make codes with SHA1, SHA256 or SHA512."),
            (link("digits=7"), "This link asks for codes of 7 digits. A monitor can make codes of 6 or 8 digits."),
            (link("digits=%2B6"), "This link asks for codes of +6 digits. A monitor can make codes of 6 or 8 digits."),
            (link("period=0"), "This link asks for a new code every 0 seconds. The period must be a whole number of seconds from 1 to 3600."),
            (link("period=7200"), "This link asks for a new code every 7200 seconds. The period must be a whole number of seconds from 1 to 3600."),
        ] {
            assert_eq!(read_totp_secret(&typed), Err(reason.to_string()), "{typed}");
        }
    }

    /// Somebody's short key goes on making codes until they enter another one.
    #[test]
    fn what_is_stored_already_is_read_when_it_is_short_too() {
        let short = read_stored_totp_secret("JBSWY3DP");
        assert_eq!(short.map(|read| read.secret).as_deref(), Some("JBSWY3DP"));
        assert!(read_totp_secret("JBSWY3DP").is_err());
        assert_eq!(read_stored_totp_secret("JBSWY3D"), None);
    }
}
