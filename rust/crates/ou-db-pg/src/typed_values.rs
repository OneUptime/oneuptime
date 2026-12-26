//! Values as the types of the columns read them (Node's `Common/Types`): what a column of the
//! type stores of a text, or the words the text is refused with.

mod address;

use ou_config::js;
use std::iter::Peekable;
use std::str::Chars;

pub use address::{
    hostname_from_string, hostname_from_text, ip_from_text, is_valid_hostname, is_valid_port,
    port_from_text, url_from_string,
};

/// The most of a refused value a message repeats (`MAX_REFUSED_VALUE_LENGTH`).
const MAX_REFUSED_VALUE_LENGTH: usize = 80;

/// The longest phone number grouped the way it is said (`ColumnLength.Phone`).
const MAX_PHONE_LENGTH: usize = 30;

/// As much of a refused value as its message repeats (`refusedValue`): 80 UTF-16 units, never
/// half of an astral character, then `…`.
pub fn refused_value(text: &str) -> String {
    if js::utf16_len(text) <= MAX_REFUSED_VALUE_LENGTH {
        return text.to_string();
    }
    format!("{}…", js::utf16_prefix(text, MAX_REFUSED_VALUE_LENGTH))
}

/// An email address as `new Email(text)` holds it: trimmed, in small letters, and one address.
pub fn email(text: &str) -> Result<String, String> {
    let address = js::trim(text).to_lowercase();
    if js::is_valid_email_strict(&address) {
        return Ok(address);
    }
    Err(format!(
        "Email {} is not in valid format.",
        refused_value(&address)
    ))
}

/// A phone number as `new Phone(text)` holds it: as typed when it reads as three, three and four
/// to seven digits (ITU-T E.123), else its digits.
pub fn phone(text: &str) -> Result<String, String> {
    let number = js::trim(text);
    if is_grouped_phone_number(number) {
        return Ok(number.to_string());
    }
    if js::utf16_len(number) <= MAX_PHONE_LENGTH {
        let digits: String = number
            .chars()
            .filter(|c| !js::is_whitespace(*c) && !matches!(c, '(' | ')' | '.' | '-'))
            .collect();
        let bare = digits.strip_prefix('+').unwrap_or(&digits);
        if (8..=15).contains(&bare.len()) && bare.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(digits);
        }
    }
    Err(format!(
        "Phone is not in valid format: {}",
        refused_value(number)
    ))
}

/// `^[+]?[(]?[0-9]{3}[)]?[-\s.]?[0-9]{3}[-\s.]?[0-9]{4,7}$`.
fn is_grouped_phone_number(number: &str) -> bool {
    fn digits(chars: &mut Peekable<Chars<'_>>, most: usize) -> usize {
        let mut read = 0;
        while read < most && chars.next_if(char::is_ascii_digit).is_some() {
            read += 1;
        }
        read
    }
    let is_separator = |c: &char| matches!(c, '-' | '.') || js::is_whitespace(*c);

    let mut chars = number.chars().peekable();
    chars.next_if_eq(&'+');
    chars.next_if_eq(&'(');
    if digits(&mut chars, 3) != 3 {
        return false;
    }
    chars.next_if_eq(&')');
    chars.next_if(is_separator);
    if digits(&mut chars, 3) != 3 {
        return false;
    }
    chars.next_if(is_separator);
    digits(&mut chars, 7) >= 4 && chars.next().is_none()
}

/// A version as `new Version(text)` holds it: three numbers, perhaps with a pre-release after a
/// `-` and a build after a `+`.
pub fn version(text: &str) -> Result<String, String> {
    if is_version(text) {
        Ok(text.to_string())
    } else {
        Err("Version is not in valid format.".to_string())
    }
}

/// `^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(-[a-zA-Z\d][-a-zA-Z.\d]*)?(\+[a-zA-Z\d][-a-zA-Z.\d]*)?$`.
fn is_version(text: &str) -> bool {
    let is_number = |number: &str| {
        !number.is_empty()
            && number.bytes().all(|b| b.is_ascii_digit())
            && (number == "0" || !number.starts_with('0'))
    };
    let is_label = |label: &str| {
        label.starts_with(|c: char| c.is_ascii_alphanumeric())
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
    };
    let (text, build) = match text.split_once('+') {
        Some((text, build)) => (text, Some(build)),
        None => (text, None),
    };
    let (numbers, pre_release) = match text.split_once('-') {
        Some((numbers, pre_release)) => (numbers, Some(pre_release)),
        None => (text, None),
    };
    numbers.split('.').count() == 3
        && numbers.split('.').all(is_number)
        && pre_release.is_none_or(is_label)
        && build.is_none_or(is_label)
}

/// A domain as `new Domain(text)` holds it: at least two labels of letters, digits and inner
/// hyphens, the last of 2 to 63 letters.
pub fn domain(text: &str) -> Result<String, String> {
    if is_domain(text) {
        Ok(text.to_string())
    } else {
        Err(format!(
            "Domain {} is not in valid format.",
            refused_value(text)
        ))
    }
}

/// `^(?:[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?\.)+[a-zA-Z]{2,63}$`.
fn is_domain(text: &str) -> bool {
    let is_label = |label: &str| {
        let bytes = label.as_bytes();
        (1..=63).contains(&bytes.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
    };
    text.rsplit_once('.').is_some_and(|(labels, top)| {
        labels.split('.').all(is_label)
            && (2..=63).contains(&top.len())
            && top.bytes().all(|b| b.is_ascii_alphabetic())
    })
}

/// A stored address as a read of it gives it back (`URL.fromStringLenient`): completed, or as it is
/// when it is empty or no address.
pub fn stored_url(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    url_from_string(text).unwrap_or_else(|_| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_value_is_cut_as_node_cuts_it() {
        assert_eq!(refused_value("short"), "short");
        let long = "x".repeat(90);
        assert_eq!(refused_value(&long), format!("{}…", "x".repeat(80)));
        // A character the cut would split is left out whole.
        let pair = format!("{}😀tail", "y".repeat(79));
        assert_eq!(refused_value(&pair), format!("{}…", "y".repeat(79)));
    }
}
