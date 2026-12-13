//! Values as the Node release's types write them to the database, each
//! refused with the words the Node release refuses it with: a phone number
//! (`Types/Phone.ts`), a host name and its port (`Types/API/Hostname.ts`),
//! an email address (`Types/Email.ts`) and the SMTP port a new server
//! starts with (`getSeededSmtpPort`).

use crate::{regex, Pattern, JS_SPACE};
use ou_config::js;

static PHONE: Pattern = Pattern::new();
static PHONE_DIGITS: Pattern = Pattern::new();
static IPV6: Pattern = Pattern::new();
static HOST: Pattern = Pattern::new();
static USER_INFO: Pattern = Pattern::new();

/// The longest a refused value is shown (`MAX_REFUSED_VALUE_LENGTH`).
const MAX_REFUSED_VALUE_LENGTH: usize = 80;

/// The longest phone number grouped the way it is said (`ColumnLength.Phone`).
const MAX_PHONE_LENGTH: usize = 30;

/// The longest host name, with its user and port (`Hostname.isValid`).
const MAX_HOSTNAME_LENGTH: usize = 512;

/// A refused value as an error shows it (`refusedValue`): cut to 80
/// characters and `…`, never inside a character.
pub fn refused_value(text: &str) -> String {
    if js::utf16_len(text) <= MAX_REFUSED_VALUE_LENGTH {
        return text.to_string();
    }
    let mut units = 0;
    let mut end = 0;
    for (index, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > MAX_REFUSED_VALUE_LENGTH {
            break;
        }
        end = index + ch.len_utf8();
    }
    format!("{}…", &text[..end])
}

/// A phone number as `Phone` holds it: as typed when it reads as three,
/// three and four digits (ITU-T E.123), else its digits, else refused.
pub fn phone(value: &str) -> Result<String, String> {
    let value = js::trim(value);
    if regex(
        &PHONE,
        &format!(r"^[+]?[(]?[0-9]{{3}}[)]?[-{JS_SPACE}.]?[0-9]{{3}}[-{JS_SPACE}.]?[0-9]{{4,7}}$"),
    )
    .is_some_and(|pattern| pattern.is_match(value))
    {
        return Ok(value.to_string());
    }
    let digits: String = if js::utf16_len(value) <= MAX_PHONE_LENGTH {
        value
            .chars()
            .filter(|ch| !(js::is_whitespace(*ch) || matches!(ch, '(' | ')' | '.' | '-')))
            .collect()
    } else {
        String::new()
    };
    if regex(&PHONE_DIGITS, r"^[+]?[0-9]{8,15}$").is_some_and(|pattern| pattern.is_match(&digits)) {
        return Ok(digits);
    }
    Err(format!(
        "Phone is not in valid format: {}",
        refused_value(value)
    ))
}

/// An email address as `Email` writes it: trimmed, in lower case, and one
/// address, else refused; none for an empty value.
pub fn email(value: &str) -> Result<Option<String>, String> {
    if value.is_empty() {
        return Ok(None);
    }
    let address = js::trim(value).to_lowercase();
    // `is_valid_email` trims what Rust calls white space; JavaScript leaves
    // some of it, which no address holds.
    if address.trim() == address && ou_auth::oidc::is_valid_email(&address) {
        return Ok(Some(address));
    }
    Err(format!(
        "Email {} is not in valid format.",
        refused_value(&address)
    ))
}

/// The SMTP port a new server starts with (`getSeededSmtpPort`): `value`
/// when it is a whole number from 1 to 65535, else none.
pub fn seeded_smtp_port(value: &str) -> Option<u16> {
    let text = js::trim(value);
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits = text.trim_start_matches('0');
    if digits.len() > 5 {
        return None;
    }
    digits.parse::<u16>().ok().filter(|port| *port >= 1)
}

/// Whether `value` is an IPv6 address, as `IP.isIPv6` reads one.
fn is_ipv6(value: &str) -> bool {
    const HEX: &str = "[0-9a-fA-F]";
    const V4_PART: &str = "(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])";
    let groups = [
        format!("(?:{HEX}{{1,4}}:){{7}}{HEX}{{1,4}}"),
        format!("(?:{HEX}{{1,4}}:){{1,7}}:"),
        format!("(?:{HEX}{{1,4}}:){{1,6}}:{HEX}{{1,4}}"),
        format!("(?:{HEX}{{1,4}}:){{1,5}}(?::{HEX}{{1,4}}){{1,2}}"),
        format!("(?:{HEX}{{1,4}}:){{1,4}}(?::{HEX}{{1,4}}){{1,3}}"),
        format!("(?:{HEX}{{1,4}}:){{1,3}}(?::{HEX}{{1,4}}){{1,4}}"),
        format!("(?:{HEX}{{1,4}}:){{1,2}}(?::{HEX}{{1,4}}){{1,5}}"),
        format!("{HEX}{{1,4}}:(?::{HEX}{{1,4}}){{1,6}}"),
        format!(":(?:(?::{HEX}{{1,4}}){{1,7}}|:)"),
        format!("[fF][eE]80:(?::{HEX}{{0,4}}){{0,4}}%[0-9a-zA-Z]{{1,}}"),
        format!(
            "(?:(?:{HEX}{{1,4}}:){{6}}|::(?:{HEX}{{1,4}}:){{0,5}}|{HEX}{{1,4}}::(?:{HEX}{{1,4}}:){{0,4}}|(?:{HEX}{{1,4}}:){{2}}:(?:{HEX}{{1,4}}:){{0,3}}|(?:{HEX}{{1,4}}:){{3}}:(?:{HEX}{{1,4}}:){{0,2}}|(?:{HEX}{{1,4}}:){{4}}:(?:{HEX}{{1,4}}:)?|(?:{HEX}{{1,4}}:){{5}}:)(?:{V4_PART}\\.){{3}}{V4_PART}"
        ),
    ];
    regex(&IPV6, &format!("^(?:{})$", groups.join("|")))
        .is_some_and(|pattern| pattern.is_match(value))
}

/// `isIPv6Authority`: bracketed, or more than one colon.
fn is_ipv6_authority(authority: &str) -> bool {
    authority.starts_with('[') || authority.matches(':').count() > 1
}

/// `^\[([0-9a-fA-F:.]+)\](?::(\d{1,5}))?$`: the address in the brackets,
/// with them, and the port after them.
fn bracketed_ipv6(authority: &str) -> Option<(&str, Option<&str>)> {
    let inner_end = authority.find(']')?;
    let inner = authority.strip_prefix('[')?.get(..inner_end - 1)?;
    if inner.is_empty()
        || !inner
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
    {
        return None;
    }
    let rest = &authority[inner_end + 1..];
    let port = match rest.strip_prefix(':') {
        Some(port) if is_short_port(port) => Some(port),
        Some(_) => return None,
        None if rest.is_empty() => None,
        None => return None,
    };
    Some((&authority[..=inner_end], port))
}

/// `^\d{1,5}$`.
fn is_short_port(port: &str) -> bool {
    (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit())
}

/// Whether `value` is a host name, perhaps with a user and a port, as
/// `Hostname.isValid` reads one.
fn is_valid_hostname(value: &str) -> bool {
    let with_user = js::trim(value);
    if with_user.is_empty() || js::utf16_len(with_user) > MAX_HOSTNAME_LENGTH {
        return false;
    }
    let authority = match with_user.rfind('@') {
        Some(at) => {
            let user_info_pattern = format!(r"^[^@/?#{JS_SPACE}\[\]]*$");
            if !regex(&USER_INFO, &user_info_pattern)
                .is_some_and(|pattern| pattern.is_match(&with_user[..at]))
            {
                return false;
            }
            &with_user[at + 1..]
        }
        None => with_user,
    };
    if authority.is_empty() {
        return false;
    }
    if let Some((bracketed, _)) = bracketed_ipv6(authority) {
        return is_ipv6(&bracketed[1..bracketed.len() - 1]);
    }
    if is_ipv6_authority(authority) {
        return is_ipv6(authority);
    }
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if port.is_some_and(|port| !is_short_port(port)) {
        return false;
    }
    regex(
        &HOST,
        r"^[a-zA-Z0-9_](?:[a-zA-Z0-9_-]{0,61}[a-zA-Z0-9_])?(?:\.[a-zA-Z0-9_](?:[a-zA-Z0-9_-]{0,61}[a-zA-Z0-9_])?)*\.?$",
    )
    .is_some_and(|pattern| pattern.is_match(host))
}

/// A port as `new Port(text)` reads it: `parseInt`, at least 0 and at
/// most 65535.
fn port(text: &str) -> Result<u32, String> {
    let text = js::trim(text);
    let (negative, unsigned) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let digits_end = unsigned
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(unsigned.len());
    let digits = &unsigned[..digits_end];
    if digits.is_empty() {
        return Err(format!("Invalid number: \"{}\".", refused_value(text)));
    }
    let number = digits.bytes().fold(0u64, |sum, digit| {
        sum.saturating_mul(10)
            .saturating_add(u64::from(digit - b'0'))
    });
    if negative && number > 0 {
        return Err("positiveNumber cannot be less than 0".to_string());
    }
    u32::try_from(number)
        .ok()
        .filter(|port| *port <= 65535)
        .ok_or_else(|| "Port is not in valid format.".to_string())
}

/// `new Hostname(hostname, port).toString()`.
fn new_hostname(hostname: &str, port_text: Option<&str>) -> Result<String, String> {
    let host = js::trim(hostname);
    if !hostname.is_empty() && !is_valid_hostname(host) {
        return Err(format!(
            "Hostname {} is not in valid format.",
            refused_value(host)
        ));
    }
    let Some(port_text) = port_text else {
        return Ok(host.to_string());
    };
    let port = port(port_text)?;
    // `formatHostAndPort`: an IPv6 address in brackets, before its port.
    let bare = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .filter(|inner| is_ipv6(inner))
        .unwrap_or(host);
    Ok(if is_ipv6(bare) {
        format!("[{bare}]:{port}")
    } else {
        format!("{bare}:{port}")
    })
}

/// The host of `authority`, with its port, without its user
/// (`Hostname.fromAuthority`).
fn hostname_from_authority(authority: &str) -> Result<String, String> {
    let authority = js::trim(authority);
    let host_and_port = match authority.rfind('@') {
        Some(at) => &authority[at + 1..],
        None => authority,
    };
    if host_and_port.is_empty() {
        return new_hostname("", None);
    }
    if let Some((host, port)) = bracketed_ipv6(host_and_port) {
        return new_hostname(host, port);
    }
    if host_and_port.matches(':').count() > 1 {
        return new_hostname(host_and_port, None);
    }
    match host_and_port.split_once(':') {
        Some((host, "")) => new_hostname(host, None),
        Some((host, port)) => new_hostname(host, Some(port)),
        None => new_hostname(host_and_port, None),
    }
}

/// A host name as `Hostname.fromString(value).toString()` writes it, or
/// refused as the Node release refuses it.
pub fn hostname(value: &str) -> Result<String, String> {
    let value = js::trim(value);
    if is_ipv6_authority(value) {
        return hostname_from_authority(value);
    }
    match value.split_once(':') {
        Some((host, rest)) => {
            // `value.split(":")[1]`: up to a second colon, which an IPv6
            // authority would have.
            new_hostname(host, Some(rest))
        }
        None => new_hostname(value, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_values_are_cut_as_the_node_release_cuts_them() {
        assert_eq!(refused_value("short"), "short");
        let long = "x".repeat(90);
        assert_eq!(refused_value(&long), format!("{}…", "x".repeat(80)));
        // A character the cut would split is left out whole.
        let pair = format!("{}😀tail", "y".repeat(79));
        assert_eq!(refused_value(&pair), format!("{}…", "y".repeat(79)));
    }

    #[test]
    fn phone_numbers_are_kept_as_typed_or_as_their_digits() {
        assert_eq!(phone(" 415-555-0100 ").as_deref(), Ok("415-555-0100"));
        assert_eq!(phone("(415) 555.0100").as_deref(), Ok("(415) 555.0100"));
        assert_eq!(phone("+1 415 555 0100").as_deref(), Ok("+14155550100"));
        assert_eq!(phone("07911 123456").as_deref(), Ok("07911123456"));
        assert_eq!(
            phone("call me maybe"),
            Err("Phone is not in valid format: call me maybe".to_string())
        );
        // Longer than a phone number grouped the way it is said.
        let long = format!("+1 {}", "1 ".repeat(20));
        assert!(phone(&long).is_err());
    }

    #[test]
    fn email_addresses_are_written_in_lower_case() {
        assert_eq!(email(""), Ok(None));
        assert_eq!(
            email(" Alerts@Fixture.Example "),
            Ok(Some("alerts@fixture.example".to_string()))
        );
        assert_eq!(
            email("   "),
            Err("Email  is not in valid format.".to_string())
        );
        assert_eq!(
            email("not an address"),
            Err("Email not an address is not in valid format.".to_string())
        );
        // White space to Rust that JavaScript does not trim.
        assert!(email("\u{85}a@b.example").is_err());
    }

    #[test]
    fn the_seeded_smtp_port_is_a_whole_number_from_1_to_65535() {
        assert_eq!(seeded_smtp_port(" 2525 "), Some(2525));
        assert_eq!(seeded_smtp_port("070"), Some(70));
        assert_eq!(seeded_smtp_port("65535"), Some(65535));
        assert_eq!(seeded_smtp_port("65536"), None);
        assert_eq!(seeded_smtp_port("0"), None);
        assert_eq!(seeded_smtp_port("000000000025"), Some(25));
        assert_eq!(seeded_smtp_port("1234567"), None);
        assert_eq!(seeded_smtp_port("25a"), None);
        assert_eq!(seeded_smtp_port(""), None);
    }

    #[test]
    fn ipv6_addresses_are_read_as_ip_reads_them() {
        for address in [
            "::1",
            "::",
            "1::",
            "2001:db8::1",
            "1:2:3:4:5:6:7:8",
            "::ffff:192.0.2.1",
            "2001:db8::1:192.0.2.1",
            "FE80::1%eth0",
        ] {
            assert!(is_ipv6(address), "{address}");
        }
        for not_one in [
            "1.2.3.4",
            "host",
            "2001:0db8:85a3:::8a2e:0370:7334",
            "::ffff:01.2.3.4",
        ] {
            assert!(!is_ipv6(not_one), "{not_one}");
        }
    }

    #[test]
    fn host_names_are_written_as_hostname_writes_them() {
        assert_eq!(
            hostname(" smtp.fixture.example ").as_deref(),
            Ok("smtp.fixture.example")
        );
        assert_eq!(
            hostname("smtp.example:0587").as_deref(),
            Ok("smtp.example:587")
        );
        assert_eq!(
            hostname("user@smtp.example").as_deref(),
            Ok("user@smtp.example")
        );
        assert_eq!(
            hostname("user@smtp.example:25").as_deref(),
            Ok("user@smtp.example:25")
        );
        assert_eq!(hostname(":25").as_deref(), Ok(":25"));
        assert_eq!(hostname("::1").as_deref(), Ok("::1"));
        assert_eq!(hostname("[::1]").as_deref(), Ok("[::1]"));
        assert_eq!(hostname("[::1]:25").as_deref(), Ok("[::1]:25"));
        assert_eq!(hostname("user@[::1]:25").as_deref(), Ok("[::1]:25"));
        assert_eq!(
            hostname("[::1]:"),
            Err("Hostname [::1]: is not in valid format.".to_string())
        );
        assert_eq!(hostname("[x]@").as_deref(), Ok(""));
        assert_eq!(
            hostname("user@"),
            Err("Hostname user@ is not in valid format.".to_string())
        );
        assert_eq!(
            hostname("[::1]@smtp.example:25:x"),
            Err("Hostname smtp.example:25:x is not in valid format.".to_string())
        );
        assert_eq!(
            hostname("[::1]@smtp.example:").as_deref(),
            Ok("smtp.example")
        );
        assert_eq!(
            hostname("[::1]@smtp.example:26").as_deref(),
            Ok("smtp.example:26")
        );
        assert_eq!(
            hostname("[::1]@smtp.example").as_deref(),
            Ok("smtp.example")
        );
        assert_eq!(
            hostname("bad host"),
            Err("Hostname bad host is not in valid format.".to_string())
        );
        assert_eq!(
            hostname("smtp.example:port"),
            Err("Invalid number: \"port\".".to_string())
        );
        assert_eq!(
            hostname("smtp.example:-5"),
            Err("positiveNumber cannot be less than 0".to_string())
        );
        assert_eq!(hostname("smtp.example:-0").as_deref(), Ok("smtp.example:0"));
        assert_eq!(
            hostname("smtp.example:+25").as_deref(),
            Ok("smtp.example:25")
        );
        assert_eq!(
            hostname("smtp.example:70000"),
            Err("Port is not in valid format.".to_string())
        );
        assert_eq!(
            hostname("smtp.example:99999999999999999999999"),
            Err("Port is not in valid format.".to_string())
        );
        assert_eq!(
            hostname("smtp.example:25abc").as_deref(),
            Ok("smtp.example:25")
        );
        assert_eq!(
            hostname("host:25:extra"),
            Err("Hostname host:25:extra is not in valid format.".to_string())
        );
        assert_eq!(
            hostname("[nope]:25"),
            Err("Hostname [nope] is not in valid format.".to_string())
        );
    }

    #[test]
    fn host_names_are_checked_as_hostname_checks_them() {
        assert!(is_valid_hostname("smtp.example"));
        assert!(is_valid_hostname("smtp.example."));
        assert!(is_valid_hostname("user:pass@smtp.example:25"));
        assert!(is_valid_hostname("[::1]:25"));
        assert!(is_valid_hostname("u@[2001:db8::1]"));
        assert!(!is_valid_hostname(""));
        assert!(!is_valid_hostname(&"a".repeat(513)));
        assert!(!is_valid_hostname("us er@host"));
        assert!(!is_valid_hostname("user@"));
        assert!(!is_valid_hostname("[1.2.3.4]"));
        assert!(is_valid_hostname("1:2"));
        assert!(!is_valid_hostname("1:2:3"));
        assert!(!is_valid_hostname("host:123456"));
        assert!(!is_valid_hostname("-host"));
        assert!(!is_valid_hostname("[::1]x"));
        assert!(!is_valid_hostname("[::1]:x"));
        assert!(!is_valid_hostname("[]"));
        assert!(!is_valid_hostname("[zz]"));
    }

    #[test]
    fn bracketed_addresses_are_split_from_their_ports() {
        assert_eq!(bracketed_ipv6("[::1]"), Some(("[::1]", None)));
        assert_eq!(bracketed_ipv6("[::1]:443"), Some(("[::1]", Some("443"))));
        assert_eq!(bracketed_ipv6("[::1]:"), None);
        assert_eq!(bracketed_ipv6("::1]"), None);
        assert_eq!(bracketed_ipv6("[::1"), None);
    }
}
