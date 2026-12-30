//! How like a device a thing from elsewhere is, by its names and its serial number: a Meraki
//! appliance a router may be (Node's `DeviceNameLikeness`, issue #5762). It gives an order and
//! no more: whoever links the two says that they are one.

use super::matching::to_serial_key;
use ou_model_hooks::js;
use std::cmp::Reverse;
use std::net::IpAddr;

/// The longest text read of one name (`MAX_LIKENESS_NAME_LENGTH`).
const MAX_NAME_LENGTH: usize = 255;
/// The shortest name looked for within another, and the shortest word two names share.
const MIN_SHARED_LENGTH: usize = 4;
/// The fewest digits a number both names have is written with, leading zeros included.
const MIN_SHARED_DIGITS: usize = 3;
/// Where "likely" starts: a shared number, or better (`LIKELY_NAME_SCORE`).
const LIKELY_SCORE: u32 = 50;

/// Words any network device could be called by, no hint which one it is (`GENERIC_NAME_WORDS`).
const GENERIC_WORDS: [&str; 30] = [
    "access",
    "appliance",
    "backup",
    "branch",
    "campus",
    "cisco",
    "core",
    "device",
    "edge",
    "firewall",
    "gateway",
    "internet",
    "main",
    "meraki",
    "network",
    "office",
    "point",
    "primary",
    "router",
    "secondary",
    "security",
    "site",
    "spare",
    "store",
    "switch",
    "teleworker",
    "unit",
    "uplink",
    "warm",
    "wireless",
];

/// How two things are alike (`NameLikeness`), the surest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Likeness {
    /// They have the same serial number.
    SerialNumber,
    /// They have the same name: its case, spaces and punctuation aside.
    Name,
    /// The name of one holds the other's whole.
    NameWithin,
    /// Both names have this number: a branch's, a store's.
    Number(String),
    /// Both names have this word.
    Word(String),
}

impl Likeness {
    /// How much it says (`NAME_LIKENESS_SCORES`).
    pub(crate) const fn score(&self) -> u32 {
        match self {
            Self::SerialNumber => 100,
            Self::Name => 90,
            Self::NameWithin => 70,
            Self::Number(_) => 50,
            Self::Word(_) => 30,
        }
    }

    /// Whether it is enough to be offered first: a word alone is not.
    pub(crate) const fn is_likely(&self) -> bool {
        self.score() >= LIKELY_SCORE
    }

    /// What a picker is told of it.
    pub(crate) const fn reason(&self) -> &'static str {
        match self {
            Self::SerialNumber => "serialNumber",
            Self::Name => "name",
            Self::NameWithin => "nameWithin",
            Self::Number(_) => "number",
            Self::Word(_) => "word",
        }
    }

    /// The number or the word both have, as the other side writes it.
    pub(crate) fn shared(&self) -> Option<&str> {
        match self {
            Self::Number(shared) | Self::Word(shared) => Some(shared),
            Self::SerialNumber | Self::Name | Self::NameWithin => None,
        }
    }
}

/// What the names of one thing are compared by.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct NameKeys {
    /// Each name in lower case, its letters and digits only (`toCompactName`).
    compact: Vec<String>,
    /// The numbers in them, without their leading zeros.
    numbers: Vec<String>,
    /// The words in them that say something.
    words: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharKind {
    Digit,
    Letter,
    Other,
}

fn kind_of(ch: char) -> CharKind {
    if ch.is_ascii_digit() {
        CharKind::Digit
    } else if ch.is_alphabetic() {
        CharKind::Letter
    } else {
        CharKind::Other
    }
}

impl NameKeys {
    fn of<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut keys = Self::default();
        for name in names {
            keys.read(name);
        }
        keys
    }

    /// One more name, unless it is an address: 10.20.113.5 is not store 113.
    fn read(&mut self, name: &str) {
        let name = js::slice(js::trim(name), MAX_NAME_LENGTH);
        if name.parse::<IpAddr>().is_ok() {
            return;
        }
        let chars: Vec<char> = name.to_lowercase().chars().collect();
        let mut compact = String::new();
        for run in chars.chunk_by(|a, b| kind_of(*a) == kind_of(*b)) {
            let text: String = run.iter().collect();
            match run.first().map(|ch| kind_of(*ch)) {
                Some(CharKind::Digit) if run.len() >= MIN_SHARED_DIGITS => {
                    let number = text.trim_start_matches('0');
                    let number = if number.is_empty() { "0" } else { number };
                    self.numbers.push(number.to_string());
                }
                Some(CharKind::Letter)
                    if run.len() >= MIN_SHARED_LENGTH
                        && !GENERIC_WORDS.contains(&text.as_str()) =>
                {
                    self.words.push(text.clone());
                }
                Some(CharKind::Digit | CharKind::Letter) => {}
                Some(CharKind::Other) | None => continue,
            }
            compact.push_str(&text);
        }
        if !compact.is_empty() {
            self.compact.push(compact);
        }
    }
}

/// Whether one compact name holds the other whole, that other being long enough to say
/// something.
fn holds_whole(one: &str, other: &str) -> bool {
    let says_something = |name: &str| name.chars().count() >= MIN_SHARED_LENGTH;
    (says_something(other) && one.contains(other)) || (says_something(one) && other.contains(one))
}

/// What a device is known by, for likenesses to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct KnownNames {
    serials: Vec<String>,
    names: NameKeys,
}

impl KnownNames {
    /// The device of these names and serial numbers.
    pub(crate) fn new<'a>(
        names: impl IntoIterator<Item = &'a str>,
        serials: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        Self {
            serials: serials
                .into_iter()
                .map(to_serial_key)
                .filter(|serial| !serial.is_empty())
                .collect(),
            names: NameKeys::of(names),
        }
    }

    /// How like the device a thing of these names and this serial number is
    /// (`getNameLikeness`): the surest rule any of the names meets with any of the device's.
    pub(crate) fn likeness(&self, other_names: &[&str], other_serial: &str) -> Option<Likeness> {
        if self.serials.contains(&to_serial_key(other_serial)) {
            return Some(Likeness::SerialNumber);
        }
        let ours = &self.names;
        let others = NameKeys::of(other_names.iter().copied());
        if others
            .compact
            .iter()
            .any(|name| ours.compact.contains(name))
        {
            return Some(Likeness::Name);
        }
        let is_within = others
            .compact
            .iter()
            .any(|other| ours.compact.iter().any(|name| holds_whole(name, other)));
        if is_within {
            return Some(Likeness::NameWithin);
        }
        let number = others
            .numbers
            .into_iter()
            .filter(|number| ours.numbers.contains(number))
            // The longest says the most, the first of several as long.
            .min_by_key(|number| Reverse(number.len()));
        if let Some(number) = number {
            return Some(Likeness::Number(number));
        }
        others
            .words
            .into_iter()
            .find(|word| ours.words.contains(word))
            .map(Likeness::Word)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn liken(names: &[&str], other_names: &[&str]) -> Option<Likeness> {
        KnownNames::new(names.iter().copied(), []).likeness(other_names, "")
    }

    fn number(shared: &str) -> Option<Likeness> {
        Some(Likeness::Number(shared.to_string()))
    }

    // `DeviceNameLikeness.test.ts`, "the rules, best first".
    #[test]
    fn the_surest_rule_counts() {
        let serial = KnownNames::new(["Somewhere else entirely"], ["  q2pn-lds0-0012 "])
            .likeness(&["LDS MX68"], "Q2PN-LDS0-0012");
        assert_eq!(serial, Some(Likeness::SerialNumber));
        assert_eq!(
            liken(&["ST-2207 edge gw/01"], &["st2207EDGEGW01"]),
            Some(Likeness::Name)
        );
        // One name holds the other whole, either way round, when four characters say it.
        for (name, other) in [
            ("LEEDS-MX-RTR", "Leeds MX"),
            ("Leeds MX", "leeds-mx-rtr-01"),
        ] {
            assert_eq!(liken(&[name], &[other]), Some(Likeness::NameWithin));
        }
        assert_eq!(liken(&["LDS"], &["LDS MX68"]), None);
        // The best rule any pair of names meets counts, and a network's name is one of them.
        assert_eq!(
            liken(
                &["Leeds 012 edge", "LDS MX68"],
                &["Branch 012 · Leeds", "lds mx68"]
            ),
            Some(Likeness::Name)
        );
        assert_eq!(
            liken(&["LEEDS-RTR-01"], &["MX68", "Leeds"]),
            Some(Likeness::NameWithin)
        );
    }

    #[test]
    fn a_number_both_names_have_is_compared_without_its_leading_zeros() {
        for (names, others, shared) in [
            (
                "ST2207EDGEGW01",
                &["STORE 2207 MX", "Store 2207 network"][..],
                "2207",
            ),
            ("BR012-EDGE-GW01", &["Branch 012 · Leeds"], "12"),
            ("Store 0386 router", &["MX for store 386"], "386"),
            // Of several the longest.
            ("Site 204 rack 10933", &["10933 · floor 204"], "10933"),
            ("Rack 000 of row 7", &["Shelf 0000"], "0"),
        ] {
            assert_eq!(liken(&[names], others), number(shared), "{names}");
        }
        // Two digits as written say nothing: a branch 12 is everywhere.
        assert_eq!(liken(&["Branch 12 router"], &["Store 12 MX"]), None);
    }

    #[test]
    fn a_word_alone_is_a_hint_and_a_generic_one_none() {
        let likeness = liken(&["Leeds router"], &["Leeds MX68"]);
        assert_eq!(likeness, Some(Likeness::Word("leeds".to_string())));
        assert!(!likeness.is_some_and(|likeness| likeness.is_likely()));
        assert_eq!(
            liken(&["Main office router"], &["Main office Meraki appliance"]),
            None
        );
    }

    // "what is never likened".
    #[test]
    fn an_address_is_no_name_and_nothing_is_like_nothing() {
        for address in ["10.20.113.5", "2001:db8::113"] {
            assert_eq!(liken(&[address], &["Store 113 MX"]), None);
        }
        assert_eq!(liken(&[], &["LDS MX68"]), None);
        assert_eq!(liken(&["LDS MX68"], &[]), None);
        assert_eq!(liken(&["   ", ""], &["MX"]), None);
        let without_serial = KnownNames::new(["x"], [""]);
        assert_eq!(without_serial.likeness(&["y"], ""), None);
        let another = KnownNames::new(["a"], ["Q2PN-AAAA-0001"]);
        assert_eq!(another.likeness(&["b"], "Q2PN-AAAA-0002"), None);
        assert_eq!(another.likeness(&["b"], ""), None);
    }

    // "letters of every script".
    #[test]
    fn letters_of_every_script_are_letters() {
        assert_eq!(
            liken(&["Филиал-Москва"], &["филиал москва"]),
            Some(Likeness::Name)
        );
        assert_eq!(
            liken(&["دفتر تهران"], &["دفتر-تهران"]),
            Some(Likeness::Name)
        );
        assert_eq!(NameKeys::of(["دفتر تهران"]).compact, ["دفترتهران"]);
    }

    // "the parts".
    #[test]
    fn a_names_numbers_and_words() {
        let keys = NameKeys::of(["ST2207EDGEGW01"]);
        assert_eq!(keys.compact, ["st2207edgegw01"]);
        assert_eq!(keys.numbers, ["2207"]);
        assert_eq!(keys.words, ["edgegw"]);
        let keys = NameKeys::of(["Branch 012 · Leeds"]);
        assert_eq!(keys.numbers, ["12"]);
        assert_eq!(keys.words, ["leeds"]);
        let none = NameKeys::of(["10.0.0.1", "192.168.1.1", ""]);
        assert_eq!(none, NameKeys::default());
    }

    #[test]
    fn likely_starts_at_a_shared_number() {
        for (likeness, reason, score, shared) in [
            (Likeness::SerialNumber, "serialNumber", 100, None),
            (Likeness::Name, "name", 90, None),
            (Likeness::NameWithin, "nameWithin", 70, None),
            (Likeness::Number("12".into()), "number", 50, Some("12")),
            (Likeness::Word("leeds".into()), "word", 30, Some("leeds")),
        ] {
            assert_eq!(likeness.reason(), reason);
            assert_eq!(likeness.score(), score);
            assert_eq!(likeness.shared(), shared);
            assert_eq!(likeness.is_likely(), score >= 50, "{reason}");
        }
    }

    // "the time it takes".
    #[test]
    fn a_name_is_read_no_further_than_its_longest() {
        let long = |letter: &str| letter.repeat(MAX_NAME_LENGTH) + " 4711";
        assert_eq!(liken(&[&long("x")], &[&long("y")]), None);

        let (ours, others) = ("a1".repeat(200_000), "1a".repeat(200_000));
        let begun = Instant::now();
        assert_eq!(liken(&[&ours], &[&others]), None);
        assert!(begun.elapsed().as_secs() < 2);
    }
}
