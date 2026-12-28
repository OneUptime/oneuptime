//! The components of a calendar - its events, its time zones - as its lines nest them.

/// How deep components may nest. A calendar's go three deep (a time zone's daylight saving rules,
/// an event's alarm); a text that goes on nesting is no calendar.
const MAX_DEPTH: usize = 16;

/// One content line: `DTSTART;TZID=Europe/Berlin:20261005T090000`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Property {
    /// Its name, in lower case.
    pub(crate) name: String,
    /// Its parameters' names, in lower case, and values, unquoted.
    parameters: Vec<(String, String)>,
    /// Its value, as written.
    pub(crate) value: String,
}

impl Property {
    /// The value of its parameter `name`, if it has one that is not empty.
    pub(crate) fn parameter(&self, name: &str) -> Option<&str> {
        self.parameters
            .iter()
            .find(|(of, _)| of == name)
            .map(|(_, value)| value.as_str())
            .filter(|value| !value.is_empty())
    }

    /// Its value as text: an escaped line break, comma, semicolon or backslash as itself.
    pub(crate) fn text(&self) -> String {
        let mut text = String::with_capacity(self.value.len());
        let mut characters = self.value.chars().peekable();
        while let Some(character) = characters.next() {
            if character != '\\' {
                text.push(character);
                continue;
            }
            match characters.peek() {
                Some('n' | 'N') => text.push('\n'),
                Some(escaped @ ('\\' | ';' | ',')) => text.push(*escaped),
                // A backslash before anything else is itself.
                _ => {
                    text.push('\\');
                    continue;
                }
            }
            characters.next();
        }
        text
    }
}

/// A component: what stands between its BEGIN and its END.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Component {
    /// Its name, in lower case: `vevent`.
    pub(crate) name: String,
    properties: Vec<Property>,
    /// The components nested in it.
    pub(crate) components: Vec<Component>,
}

impl Component {
    /// Its properties named `name`, in their order.
    pub(crate) fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Property> {
        self.properties
            .iter()
            .filter(move |property| property.name == name)
    }

    /// Its first property named `name`.
    pub(crate) fn first(&self, name: &str) -> Option<&Property> {
        self.properties
            .iter()
            .find(|property| property.name == name)
    }

    /// Whether it has a property named `name`.
    pub(crate) fn has(&self, name: &str) -> bool {
        self.first(name).is_some()
    }

    /// The text of its first property named `name`; empty when it has none.
    pub(crate) fn text(&self, name: &str) -> String {
        self.first(name).map(Property::text).unwrap_or_default()
    }
}

/// Why a text is no calendar: a line that is neither a property nor the begin or end of a
/// component, a component that is never ended, or nesting without end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Malformed;

/// The components `lines` hold, outermost first.
pub(crate) fn parse(lines: &[String]) -> Result<Vec<Component>, Malformed> {
    let mut roots = Vec::new();
    let mut open: Vec<Component> = Vec::new();
    for line in lines {
        let property = parse_line(line)?;
        let has_no_parameters = property.parameters.is_empty();
        match property.name.as_str() {
            "begin" if has_no_parameters => {
                if open.len() == MAX_DEPTH {
                    return Err(Malformed);
                }
                open.push(Component {
                    name: property.value.trim().to_lowercase(),
                    ..Component::default()
                });
            }
            "end" if has_no_parameters => {
                let ended = open.pop().ok_or(Malformed)?;
                if ended.name != property.value.trim().to_lowercase() {
                    return Err(Malformed);
                }
                match open.last_mut() {
                    Some(parent) => parent.components.push(ended),
                    None => roots.push(ended),
                }
            }
            _ => match open.last_mut() {
                Some(component) => component.properties.push(property),
                None => return Err(Malformed),
            },
        }
    }
    if open.is_empty() {
        Ok(roots)
    } else {
        // A calendar cut off half way.
        Err(Malformed)
    }
}

/// A content line's name, parameters and value. A colon, a semicolon or a comma in a quoted
/// parameter value is part of it.
fn parse_line(line: &str) -> Result<Property, Malformed> {
    let name_end = line.find([';', ':']).ok_or(Malformed)?;
    let (name, mut rest) = line.split_at(name_end);
    let mut parameters = Vec::new();
    while let Some(parameter) = rest.strip_prefix(';') {
        let name_end = parameter.find('=').ok_or(Malformed)?;
        let (parameter_name, value) = parameter.split_at(name_end);
        if parameter_name.contains([';', ':']) {
            return Err(Malformed);
        }
        let value = value.get(1..).unwrap_or_default();
        let end = unquoted_end(value).ok_or(Malformed)?;
        let (value, after) = value.split_at(end);
        parameters.push((
            parameter_name.trim().to_lowercase(),
            value.trim().trim_matches('"').to_string(),
        ));
        rest = after;
    }
    let value = rest.strip_prefix(':').ok_or(Malformed)?;
    Ok(Property {
        name: name.trim().to_lowercase(),
        parameters,
        value: value.to_string(),
    })
}

/// Where a parameter's value ends: the first `;` or `:` outside quotes.
fn unquoted_end(value: &str) -> Option<usize> {
    let mut is_quoted = false;
    value
        .char_indices()
        .find(|(_, character)| {
            if *character == '"' {
                is_quoted = !is_quoted;
            }
            !is_quoted && matches!(character, ';' | ':')
        })
        .map(|(at, _)| at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Result<Vec<Component>, Malformed> {
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        parse(&lines)
    }

    #[test]
    fn components_nest_and_keep_their_own_properties() -> Result<(), Malformed> {
        let calendars = parsed(
            "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:1\nBEGIN:VALARM\nDURATION:PT5M\nEND:VALARM\nSUMMARY:One\\, two\\; three\\nfour \\\\ \\x\nEND:VEVENT\nEND:VCALENDAR\nBEGIN:VCALENDAR\nEND:VCALENDAR",
        )?;
        assert_eq!(calendars.len(), 2);
        let event = calendars
            .first()
            .and_then(|calendar| calendar.components.first())
            .ok_or(Malformed)?;
        assert_eq!(event.name, "vevent");
        assert_eq!(event.text("uid"), "1");
        // The alarm's duration is not the event's.
        assert!(!event.has("duration"));
        assert_eq!(event.text("summary"), "One, two; three\nfour \\ \\x");
        assert_eq!(event.text("status"), "");
        Ok(())
    }

    #[test]
    fn a_lines_parameters_are_read_quotes_aside() -> Result<(), Malformed> {
        let line = parse_line(
            "DTSTART;TZID=\"(UTC+01:00) Berlin; Rome\";VALUE=DATE-TIME:20261005T090000",
        )?;
        assert_eq!(line.name, "dtstart");
        assert_eq!(line.parameter("tzid"), Some("(UTC+01:00) Berlin; Rome"));
        assert_eq!(line.parameter("value"), Some("DATE-TIME"));
        assert_eq!(line.parameter("range"), None);
        assert_eq!(line.value, "20261005T090000");
        let line = parse_line("SUMMARY:Review; at 10:00")?;
        assert_eq!(line.value, "Review; at 10:00");
        assert_eq!(parse_line("EXDATE;TZID=:20261005")?.parameter("tzid"), None);
        Ok(())
    }

    #[test]
    fn what_is_not_a_calendars_line_is_malformed() {
        for line in [
            "SUMMARY",
            "DTSTART;TZID",
            "DTSTART;TZID=\"Berlin",
            "DTSTART;X:Y=Z",
        ] {
            assert_eq!(parse_line(line), Err(Malformed), "{line}");
        }
        for text in [
            // Cut off half way, ended twice, mismatched END tag, and a property of nothing.
            "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:x",
            "BEGIN:VCALENDAR\nEND:VCALENDAR\nEND:VCALENDAR",
            "BEGIN:VCALENDAR\nEND:VCALENDAR\nUID:x",
            "BEGIN:VEVENT\nUID:1\nEND:VCALENDAR",
            "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:1\nEND:VCALENDAR\nEND:VEVENT",
        ] {
            assert_eq!(parsed(text), Err(Malformed), "{text}");
        }
        assert!(parsed("BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:1\nEND:vevent\nEND:vcalendar").is_ok());
        let nested = "BEGIN:VEVENT\n".repeat(200_000);
        assert_eq!(parsed(&nested), Err(Malformed));
    }
}
