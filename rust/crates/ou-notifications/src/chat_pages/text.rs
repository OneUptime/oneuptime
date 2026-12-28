//! What follows "page": who to page, then what to tell them (Node's `WorkspacePageText`).
//!
//! ```text
//! /oneuptime page @nawaz The checkout API is throwing 500s
//! /oneuptime page @nawaz, @simon: the replica is 10 minutes behind
//! ```
//!
//! Each chat hands over tokens: the people and groups it knows as mentions, by their ids, and
//! the text around them.
//!
//! - Who: the mentions the text starts with, with spaces, commas, "&", "+" or "and" between
//!   them.
//! - The message: everything after that, without a ":" or a dash that only parts it from the
//!   names. A mention inside it is part of it, written "@name".
//!
//! An "@name" sent as plain text names nobody the chat can tell, so it is kept to be said. The
//! name of a team or a schedule at the start of the text fills in the form, and never pages by
//! itself: "database is slow" must not page a team named "Database".

/// A person the text mentions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MentionedPerson {
    /// Their id in the chat.
    pub(crate) id: String,
    /// Their name as the chat wrote it, without the "@". May be empty.
    pub(crate) name: String,
}

/// A group the text mentions: a Slack user group, a Microsoft Teams tag, @here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MentionedGroup {
    /// As the chat wrote it, without the "@": "payments-oncall", "here".
    pub(crate) name: String,
    /// The chat's id for it. Empty for @here, @channel and @everyone.
    pub(crate) id: String,
}

/// What a chat sent after "page", in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PageToken {
    Text(String),
    Person(MentionedPerson),
    Group(MentionedGroup),
}

/// The text, read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PageText {
    /// The people mentioned before the message, each once, in order.
    pub(crate) people: Vec<MentionedPerson>,
    /// The groups mentioned before the message, each once, in order.
    pub(crate) groups: Vec<MentionedGroup>,
    /// The "@name"s sent as plain text before the message.
    pub(crate) unknown_names: Vec<String>,
    /// The message, as typed, trimmed. Empty when there is none.
    pub(crate) message: String,
    /// Whether "as observers" was typed right after the people.
    pub(crate) as_observers: bool,
}

/// What pages the people named as observers, longest first.
const OBSERVER_PHRASES: [&str; 3] = ["as an observer", "as observers", "as observer"];

/// Words that join two people: "@nawaz and @simon".
const JOINING_WORDS: [&str; 3] = ["and", "&", "+"];

/// A blank, a line's end, a no-break space, or the ideographic space of CJK input.
const fn is_space(character: char) -> bool {
    matches!(character, ' ' | '\n' | '\t' | '\r' | '\u{a0}' | '\u{3000}')
}

/// What may part the people from the message: "@nawaz: ...", "@nawaz - ...".
const fn is_separator(character: char) -> bool {
    matches!(character, ':' | '-' | '–' | '—')
}

/// Whether a name or a phrase may end before `next`.
fn ends_a_word(next: Option<char>) -> bool {
    next.is_none_or(|next| is_space(next) || is_separator(next) || next == ',')
}

/// Whether a mention comes next in `text`, or as the next token when `text` ends first.
fn is_mention_next(text: &str, tokens: &[PageToken]) -> bool {
    let mut text = text;
    let mut tokens = tokens.iter();
    loop {
        let rest = text.trim_start_matches(is_space);
        if !rest.is_empty() {
            return rest.len() > 1 && rest.starts_with('@');
        }
        match tokens.next() {
            Some(PageToken::Text(next)) => text = next,
            Some(PageToken::Person(_) | PageToken::Group(_)) => return true,
            None => return false,
        }
    }
}

impl PageText {
    /// Reads the tokens a chat sent after "page".
    pub(crate) fn read(tokens: &[PageToken]) -> Self {
        let mut read = Self::default();
        let mut message = String::new();
        // "and" joins only after somebody.
        let mut has_named_somebody = false;
        for (index, token) in tokens.iter().enumerate() {
            let after = tokens.get(index + 1..).unwrap_or_default();
            match token {
                PageToken::Person(person) => read.add_person(person),
                PageToken::Group(group) => read.add_group(group),
                PageToken::Text(text) => {
                    let rest = read.names_at_the_start(text, after, has_named_somebody);
                    has_named_somebody |= !read.unknown_names.is_empty();
                    if !rest.is_empty() {
                        message.push_str(rest);
                        message.extend(after.iter().map(PageToken::as_text));
                        break;
                    }
                    continue;
                }
            }
            has_named_somebody = true;
        }
        (read.as_observers, read.message) = page_as(without_separator(&message));
        read
    }

    fn add_person(&mut self, person: &MentionedPerson) {
        if !self.people.iter().any(|named| named.id == person.id) {
            self.people.push(MentionedPerson {
                id: person.id.clone(),
                name: person.name.trim().to_owned(),
            });
        }
    }

    /// Each group once: by the chat's id, or by name when it has none.
    fn add_group(&mut self, group: &MentionedGroup) {
        let group = MentionedGroup {
            name: group.name.trim().to_owned(),
            id: group.id.trim().to_owned(),
        };
        let is_named = self.groups.iter().any(|named| {
            if group.id.is_empty() {
                named.id.is_empty() && named.name == group.name
            } else {
                named.id == group.id
            }
        });
        if !is_named && !(group.name.is_empty() && group.id.is_empty()) {
            self.groups.push(group);
        }
    }

    /// Takes the "@name"s `text` starts with, and hands back what follows them: where the
    /// message starts, or nothing when the text ends first.
    fn names_at_the_start<'a>(
        &mut self,
        text: &'a str,
        after: &[PageToken],
        mut has_named_somebody: bool,
    ) -> &'a str {
        let mut rest = text;
        loop {
            rest = rest.trim_start_matches(|next| is_space(next) || next == ',');
            let end = rest
                .find(|next| is_space(next) || next == ',')
                .unwrap_or(rest.len());
            let (word, following) = rest.split_at(end);
            if word.is_empty() {
                return "";
            }
            let joins = JOINING_WORDS.contains(&word.to_lowercase().as_str());
            if has_named_somebody && joins && is_mention_next(following, after) {
                rest = following;
                continue;
            }
            let name = word.trim_end_matches([',', ':', ';', '.', '!', '?']);
            if name.len() < 2 || !name.starts_with('@') {
                return rest;
            }
            if !self.unknown_names.iter().any(|named| named == name) {
                self.unknown_names.push(name.to_owned());
            }
            has_named_somebody = true;
            rest = following;
        }
    }

    /// Whether nobody was mentioned before the message.
    pub(crate) fn names_nobody(&self) -> bool {
        self.people.is_empty() && self.groups.is_empty() && self.unknown_names.is_empty()
    }
}

impl PageToken {
    /// The token inside a message: a mention by its name.
    fn as_text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Person(person) => {
                let name = person.name.trim();
                format!("@{}", if name.is_empty() { "someone" } else { name })
            }
            Self::Group(group) => format!("@{}", group.name.trim()),
        }
    }
}

/// "as observers: the mesh network is down" pages observers with "the mesh network is down".
/// "as soon as you can" is a message like any other.
fn page_as(message: &str) -> (bool, String) {
    for phrase in OBSERVER_PHRASES {
        let Some(start) = message.get(..phrase.len()) else {
            continue;
        };
        let rest = &message[phrase.len()..];
        if start.eq_ignore_ascii_case(phrase) && ends_a_word(rest.chars().next()) {
            let rest = rest.strip_prefix(',').unwrap_or(rest);
            return (true, without_separator(rest).to_owned());
        }
    }
    (false, message.to_owned())
}

/// The message without what only parted it from the names: white space, one ":" or dash, and
/// white space again.
fn without_separator(text: &str) -> &str {
    let text = text.trim_start_matches(is_space);
    text.strip_prefix(is_separator).unwrap_or(text).trim()
}

/// The name, of `names`, that `text` starts with as a whole word, in any case, with what
/// follows it: the longest when several do. For filling in the form.
pub(crate) fn split_name<'a>(
    text: &str,
    names: impl IntoIterator<Item = &'a str>,
) -> Option<(&'a str, String)> {
    let text = text.trim_start();
    let lower_text = text.to_lowercase();
    let name = names
        .into_iter()
        .map(str::trim)
        .filter(|name| {
            lower_text
                .strip_prefix(&name.to_lowercase())
                .is_some_and(|after| !name.is_empty() && ends_a_word(after.chars().next()))
        })
        // The first of the longest.
        .reduce(|found, name| {
            if name.len() > found.len() {
                name
            } else {
                found
            }
        })?;
    let after: String = text.chars().skip(name.chars().count()).collect();
    Some((name, without_separator(&after).to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> PageToken {
        PageToken::Text(text.to_owned())
    }

    fn person(id: &str, name: &str) -> PageToken {
        PageToken::Person(MentionedPerson {
            id: id.to_owned(),
            name: name.to_owned(),
        })
    }

    fn group(id: &str, name: &str) -> PageToken {
        PageToken::Group(MentionedGroup {
            name: name.to_owned(),
            id: id.to_owned(),
        })
    }

    /// The people's ids, the groups' names, the names nobody knows, and the message.
    fn read(tokens: &[PageToken]) -> (Vec<String>, Vec<String>, Vec<String>, String) {
        let read = PageText::read(tokens);
        let people = read.people.into_iter().map(|person| person.id);
        let groups = read.groups.into_iter().map(|group| group.name);
        (
            people.collect(),
            groups.collect(),
            read.unknown_names,
            read.message,
        )
    }

    fn owned(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| (*text).to_owned()).collect()
    }

    #[test]
    fn the_people_come_first_and_the_message_after_them() {
        assert_eq!(
            read(&[text(" "), person("U1", "ada"), text(" The API is down")]),
            (owned(&["U1"]), vec![], vec![], "The API is down".to_owned())
        );
        assert_eq!(
            read(&[
                person("U1", "ada"),
                text(", "),
                person("U2", "grace"),
                text(" and "),
                group("S1", "payments-oncall"),
                text(" & @linus: the replica is behind, ask "),
                person("U3", "alan"),
                text(" and "),
                person("U4", ""),
            ]),
            (
                owned(&["U1", "U2"]),
                owned(&["payments-oncall"]),
                owned(&["@linus"]),
                "the replica is behind, ask @alan and @someone".to_owned()
            )
        );
    }

    #[test]
    fn a_word_that_joins_nobody_starts_the_message() {
        assert_eq!(
            read(&[person("U1", "ada"), text(" and the API is down")]).3,
            "and the API is down"
        );
        assert_eq!(read(&[text("and @ada")]).3, "and @ada");
        assert_eq!(read(&[text("@ada and @")]).3, "and @");
        // Joined across two texts.
        assert_eq!(
            read(&[text("@ada and"), text(" "), person("U1", "ada"), text("hi")]),
            (owned(&["U1"]), vec![], owned(&["@ada"]), "hi".to_owned())
        );
    }

    #[test]
    fn everybody_is_named_once() {
        assert_eq!(
            read(&[
                person("U1", "ada"),
                person("U1", "Ada"),
                group("", "here"),
                group("", "here"),
                group("", "channel"),
                group("S1", "ops"),
                group("S1", "Ops"),
                group("", ""),
                text("@x @x"),
            ]),
            (
                owned(&["U1"]),
                owned(&["here", "channel", "ops"]),
                owned(&["@x"]),
                String::new()
            )
        );
    }

    #[test]
    fn observers_are_asked_for_right_after_the_people() {
        let observers = |message: &str| {
            let read = PageText::read(&[person("U1", "ada"), text(message)]);
            (read.as_observers, read.message)
        };
        let down = "the mesh is down".to_owned();
        assert_eq!(
            observers(" as observers: the mesh is down"),
            (true, down.clone())
        );
        assert_eq!(
            observers(" As an observer, - the mesh is down"),
            (true, down.clone())
        );
        assert_eq!(observers(" as observer the mesh is down"), (true, down));
        assert_eq!(observers(" as observers"), (true, String::new()));
        assert_eq!(
            observers(" as observersish as you like"),
            (false, "as observersish as you like".to_owned())
        );
        assert_eq!(
            observers(" as soon as you can – ü"),
            (false, "as soon as you can – ü".to_owned())
        );
    }

    #[test]
    fn a_name_at_the_start_is_parted_from_the_message() {
        let names = ["Primary", "Primary On-Call", "Datenbänke", " "];
        let split =
            |text: &str| split_name(text, names).map(|(name, message)| (name.to_owned(), message));
        let found = |name: &str, message: &str| Some((name.to_owned(), message.to_owned()));
        assert_eq!(
            split("  primary on-call: the DB is down"),
            found("Primary On-Call", "the DB is down")
        );
        assert_eq!(split("PRIMARY, down"), found("Primary", ", down"));
        assert_eq!(split("datenbänke"), found("Datenbänke", ""));
        assert_eq!(split("Primaryish is down"), None);
        assert_eq!(split(""), None);
    }
}
