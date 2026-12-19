//! Which packets a capture keeps, as a BPF filter expression - the probe's half of Node's
//! `Types/PacketCapture/PacketCaptureFilter.ts`: [`validate`] and [`normalize`].
//!
//! The probe hands the expression to tcpdump as ONE argument, after "--", never through a
//! shell, so it can only ever be read as a filter. [`validate`] is the second line: it refuses
//! everything a BPF filter never needs (quotes, semicolons, backticks, dollar signs, line
//! breaks, a leading dash) and catches the mistakes that are easy to spot (an unclosed bracket,
//! a dangling "and"). tcpdump itself is the final judge of the grammar: a filter it cannot
//! compile fails the capture with tcpdump's own words.

/// The longest BPF filter expression accepted (`PACKET_CAPTURE_MAX_FILTER_LENGTH`).
pub const PACKET_CAPTURE_MAX_FILTER_LENGTH: usize = 500;

/// Words that join two parts of a filter, so a filter cannot start with them.
const JOINING_WORDS: [&str; 4] = ["and", "or", "&&", "||"];

/// Words that need something after them, so a filter cannot end with them.
const OPEN_ENDED_WORDS: [&str; 6] = ["and", "or", "&&", "||", "not", "!"];

/// What every BPF filter is written with: names and numbers, spaces, the address separators
/// (`. : /`), grouping (`( ) [ ]`) and the operators `! & | < > = + - * % ^`, and `_`.
fn is_filter_character(character: char) -> bool {
    character.is_ascii_alphanumeric()
        || matches!(
            character,
            ' ' | '.'
                | ':'
                | '/'
                | '('
                | ')'
                | '['
                | ']'
                | '!'
                | '&'
                | '|'
                | '<'
                | '>'
                | '='
                | '+'
                | '*'
                | '%'
                | '^'
                | '_'
                | '-'
        )
}

/// The expression as it is stored and run: trimmed, with runs of spaces made one. Nothing else
/// changes, so what someone typed is what tcpdump reads (`PacketCaptureFilterUtil.normalize`).
pub fn normalize(expression: &str) -> String {
    let trimmed = ou_config::js::trim(expression);
    let mut normalized = String::with_capacity(trimmed.len());
    let mut after_space = false;
    for character in trimmed.chars() {
        if character == ' ' {
            if !after_space {
                normalized.push(' ');
            }
            after_space = true;
        } else {
            normalized.push(character);
            after_space = false;
        }
    }
    normalized
}

/// What is wrong with a BPF expression, in words, or `None` when nothing this side of tcpdump
/// can tell (`PacketCaptureFilterUtil.validate`). The empty expression is fine: it keeps every
/// packet.
pub fn validate(expression: &str) -> Option<String> {
    if expression
        .chars()
        .any(|character| u32::from(character) < 32 || u32::from(character) == 127)
    {
        return Some("Write the filter on one line.".to_string());
    }

    let filter = normalize(expression);
    if filter.is_empty() {
        return None;
    }

    // JavaScript counts a string's length in UTF-16 code units.
    if filter.encode_utf16().count() > PACKET_CAPTURE_MAX_FILTER_LENGTH {
        return Some(format!(
            "The filter is longer than {PACKET_CAPTURE_MAX_FILTER_LENGTH} characters."
        ));
    }

    if let Some(character) = filter.chars().find(|c| !is_filter_character(*c)) {
        return Some(format!(
            "The filter can't contain \"{character}\". A BPF filter is written with letters, numbers, spaces and . : / ( ) [ ] ! & | < > = + - * % ^ _"
        ));
    }

    if filter.starts_with('-') {
        return Some("The filter can't start with \"-\".".to_string());
    }

    if let Some(error) = find_bracket_error(&filter) {
        return Some(error);
    }

    let words: Vec<&str> = filter
        .split([' ', '(', ')'])
        .filter(|word| !word.is_empty())
        .collect();

    if let Some(first) = words.first() {
        if JOINING_WORDS.contains(&first.to_lowercase().as_str()) {
            return Some(format!("The filter can't start with \"{first}\"."));
        }
    }

    if let Some(last) = words.last() {
        if OPEN_ENDED_WORDS.contains(&last.to_lowercase().as_str()) {
            return Some(format!(
                "The filter ends with \"{last}\": add what should follow it."
            ));
        }
    }

    None
}

/// The first bracket that is not closed, closed twice or closed out of turn.
fn find_bracket_error(filter: &str) -> Option<String> {
    let mut open: Vec<char> = Vec::new();
    for (index, character) in filter.char_indices() {
        if character == '(' || character == '[' {
            open.push(character);
            continue;
        }
        let expected = match character {
            ')' => '(',
            ']' => '[',
            _ => continue,
        };
        if open.last() != Some(&expected) {
            return Some(format!(
                "The filter closes a \"{character}\" that was never opened."
            ));
        }
        open.pop();
        if character == ')' && filter[..index].trim_end().ends_with('(') {
            return Some("The filter has an empty \"()\".".to_string());
        }
    }
    open.last()
        .map(|bracket| format!("The filter has a \"{bracket}\" that is never closed."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filter_is_stored_and_run_trimmed_with_single_spaces() {
        assert_eq!(normalize("  port   53 "), "port 53");
        assert_eq!(normalize(""), "");
    }

    #[test]
    fn the_filters_the_dashboard_builds_pass() {
        for filter in [
            "",
            "   ",
            "host 10.0.0.5",
            "net 10.0.0.0/24 and tcp port 443",
            "udp port 5060",
            "portrange 8000-8080",
            "host 10.0.0.5 and (icmp or icmp6)",
            "host 10.0.0.5 and (tcp port 443 or udp port 53)",
            "tcp[13] & 2 != 0",
            "not port 22",
            "host fe80::1",
        ] {
            assert_eq!(validate(filter), None, "{filter:?} was refused");
        }
    }

    #[test]
    fn what_a_bpf_filter_never_needs_is_refused_in_words() {
        assert_eq!(
            validate("port 53; reboot").as_deref(),
            Some("The filter can't contain \";\". A BPF filter is written with letters, numbers, spaces and . : / ( ) [ ] ! & | < > = + - * % ^ _")
        );
        for filter in [
            "port `id`",
            "host $(id)",
            "port '53'",
            "port \"53\"",
            "a\\b",
        ] {
            assert!(
                validate(filter).is_some_and(|error| error.starts_with("The filter can't contain")),
                "{filter:?} was let through"
            );
        }
        assert_eq!(
            validate("-w /tmp/x").as_deref(),
            Some("The filter can't start with \"-\".")
        );
        assert_eq!(
            validate("port 53\nhost 10.0.0.5").as_deref(),
            Some("Write the filter on one line.")
        );
        assert_eq!(
            validate("port 53\t").as_deref(),
            Some("Write the filter on one line.")
        );
        assert_eq!(
            validate(&"a".repeat(501)).as_deref(),
            Some("The filter is longer than 500 characters.")
        );
    }

    #[test]
    fn the_mistakes_that_are_easy_to_spot_are_named() {
        assert_eq!(
            validate("(port 53").as_deref(),
            Some("The filter has a \"(\" that is never closed.")
        );
        assert_eq!(
            validate("port 53)").as_deref(),
            Some("The filter closes a \")\" that was never opened.")
        );
        assert_eq!(
            validate("tcp[13) & 2").as_deref(),
            Some("The filter closes a \")\" that was never opened.")
        );
        assert_eq!(
            validate("port 53 and ( )").as_deref(),
            Some("The filter has an empty \"()\".")
        );
        assert_eq!(
            validate("and port 53").as_deref(),
            Some("The filter can't start with \"and\".")
        );
        assert_eq!(
            validate("port 53 OR").as_deref(),
            Some("The filter ends with \"OR\": add what should follow it.")
        );
        assert_eq!(
            validate("port 53 and not").as_deref(),
            Some("The filter ends with \"not\": add what should follow it.")
        );
    }
}
