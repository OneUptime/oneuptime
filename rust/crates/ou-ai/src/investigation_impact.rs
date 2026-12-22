//! The impact's numbers an investigation's answer closes with (Node's
//! `Utils/AI/InvestigationImpactNumbers`, #14462): who and what the incident or alert hurts,
//! in one fenced `impact-numbers` block holding JSON. The block is taken off the report before
//! anyone reads it, and the numbers are recorded on the run for the card.
//!
//! Only what reads as a measurement is kept: a count that is no number, a word for what was
//! counted that is none of OneUptime's, or more SLOs burnt than there are is left out, and a
//! block with nothing left records nothing.

use serde_json::{json, Map, Value};

/// The fenced block's language (`INVESTIGATION_IMPACT_NUMBERS_LANGUAGE`).
const IMPACT_NUMBERS_LANGUAGE: &str = "impact-numbers";
/// The largest count that is a measurement (`MAX_INVESTIGATION_IMPACT_COUNT`).
const MAX_COUNT: f64 = 1_000_000_000_000.0;
/// The longest block that is read, in UTF-16 units (`MAX_INVESTIGATION_IMPACT_BLOCK_LENGTH`).
const MAX_BLOCK_LENGTH: usize = 2_000;
/// The longest text a count is read from.
const MAX_COUNT_DIGITS: usize = 13;

/// What a users' count counted (`InvestigationImpactCounted`): failed requests are not users.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpactCounted {
    /// People.
    Users,
    /// Their sessions.
    Sessions,
    /// Requests, or the spans and calls that stand for them.
    Requests,
}

impl ImpactCounted {
    /// What a word the model counted with means.
    fn of_word(word: &str) -> Option<Self> {
        Some(match word.trim().to_lowercase().as_str() {
            "users" | "user" | "people" | "customers" | "customer" | "visitors" | "end users" => {
                Self::Users
            }
            "sessions" | "session" | "user sessions" | "browser sessions" => Self::Sessions,
            "requests" | "request" | "failed requests" | "slow requests" | "calls"
            | "transactions" | "errors" | "spans" | "root spans" => Self::Requests,
            _ => return None,
        })
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Users => "users",
            Self::Sessions => "sessions",
            Self::Requests => "requests",
        }
    }

    const fn nouns(self) -> (&'static str, &'static str) {
        match self {
            Self::Users => ("user", "users"),
            Self::Sessions => ("session", "sessions"),
            Self::Requests => ("request", "requests"),
        }
    }
}

/// The numbers of one answer (`InvestigationImpactNumbers`), each only when it was measured.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImpactNumbers {
    /// How many users, sessions or requests it hurts.
    pub users: Option<(u64, ImpactCounted)>,
    /// How many services it reaches.
    pub services: Option<u64>,
    /// How many of the SLOs that count it, it burns, and how many count it.
    pub slos: Option<(u64, u64)>,
}

/// A count, from a number or the digits of one.
fn read_count(value: Option<&Value>) -> Option<u64> {
    let count = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => {
            let digits = text.trim();
            let is_digits = !digits.is_empty()
                && digits.len() <= MAX_COUNT_DIGITS
                && digits.bytes().all(|byte| byte.is_ascii_digit());
            is_digits.then(|| digits.parse::<f64>().ok()).flatten()?
        }
        _ => return None,
    };
    let whole = count.round();
    if !count.is_finite() || count < 0.0 || whole > MAX_COUNT {
        return None;
    }
    // Held to MAX_COUNT above, which a u64 holds exactly.
    format!("{whole:.0}").parse().ok()
}

/// "1 request" or "1240 requests" (`countOf`).
fn count_of(count: u64, (one, other): (&str, &str)) -> String {
    format!("{count} {}", if count == 1 { one } else { other })
}

impl ImpactNumbers {
    /// What a block's JSON measured, or `None` for nothing
    /// (`parseInvestigationImpactNumbers`).
    fn parse(value: &Value) -> Option<Self> {
        let value = value.as_object()?;
        let part = |name: &str| value.get(name).and_then(Value::as_object);
        let numbers = Self {
            users: part("users").and_then(|users| {
                let counted = users.get("counted").and_then(Value::as_str);
                read_count(users.get("count")).zip(counted.and_then(ImpactCounted::of_word))
            }),
            services: part("services").and_then(|services| read_count(services.get("count"))),
            slos: part("slos").and_then(|slos| {
                read_count(slos.get("affected"))
                    .zip(read_count(slos.get("total")))
                    .filter(|(affected, total)| *total >= 1 && affected <= total)
            }),
        };
        (numbers != Self::default()).then_some(numbers)
    }

    /// The numbers in one line of English (`describeInvestigationImpactNumbers`).
    pub fn describe(&self) -> String {
        let parts: Vec<String> = [
            self.users
                .map(|(count, counted)| count_of(count, counted.nouns())),
            self.services
                .map(|count| count_of(count, ("service", "services"))),
            self.slos.map(|(affected, total)| {
                format!("{affected} of {}", count_of(total, ("SLO", "SLOs")))
            }),
        ]
        .into_iter()
        .flatten()
        .collect();
        format!("Affected: {}.", parts.join(", "))
    }

    /// The numbers as the run records them for the card
    /// (`investigationImpactNumbersToJSON`).
    pub fn to_json(&self) -> Value {
        let mut json = Map::new();
        if let Some((count, counted)) = self.users {
            json.insert(
                "users".to_string(),
                json!({ "count": count, "counted": counted.name() }),
            );
        }
        if let Some(count) = self.services {
            json.insert("services".to_string(), json!({ "count": count }));
        }
        if let Some((affected, total)) = self.slos {
            json.insert(
                "slos".to_string(),
                json!({ "affected": affected, "total": total }),
            );
        }
        Value::Object(json)
    }
}

/// A line that fences a block (`readFence`): its marker, how many, and what follows them.
fn read_fence(line: &str) -> Option<(char, usize, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let line = &line[indent.min(3)..];
    let marker = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let rest = line.trim_start_matches(marker);
    let length = line.len() - rest.len();
    (length >= 3).then_some((marker, length, rest))
}

/// An answer without its impact numbers' blocks, as it is posted, and the numbers of the last
/// block that reads (`takeInvestigationImpactNumbers`). A block the answer was cut short in
/// goes to its end.
pub fn take_impact_numbers(markdown: &str) -> (String, Option<ImpactNumbers>) {
    let mut kept: Vec<&str> = Vec::new();
    let mut numbers = None;
    let mut is_taken = false;
    let mut lines = markdown.split('\n');
    while let Some(line) = lines.next() {
        let opening = read_fence(line.trim_end_matches('\r'))
            .filter(|(_, _, rest)| rest.trim().eq_ignore_ascii_case(IMPACT_NUMBERS_LANGUAGE));
        let Some((marker, length, _)) = opening else {
            kept.push(line);
            continue;
        };
        is_taken = true;
        let mut body: Vec<&str> = Vec::new();
        for line in lines.by_ref() {
            let closes = read_fence(line.trim_end_matches('\r')).is_some_and(
                |(closing, closing_length, rest)| {
                    closing == marker && closing_length >= length && rest.trim().is_empty()
                },
            );
            if closes {
                break;
            }
            body.push(line);
        }
        let text = body.join("\n");
        let text = text.trim();
        if text.encode_utf16().count() <= MAX_BLOCK_LENGTH {
            let read = serde_json::from_str::<Value>(text)
                .ok()
                .and_then(|value| ImpactNumbers::parse(&value));
            numbers = read.or(numbers);
        }
    }
    if is_taken {
        (kept.join("\n").trim().to_string(), numbers)
    } else {
        (markdown.to_string(), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_block_is_taken_off_the_report_and_its_numbers_kept() {
        let (report, numbers) = take_impact_numbers(
            "**Summary** — Checkout is down.\n\n```impact-numbers\n{\"users\": {\"count\": 1240, \"counted\": \"failed requests\"}, \"services\": {\"count\": \"1\"}, \"slos\": {\"affected\": 1, \"total\": 2}}\n```\n",
        );
        assert_eq!(report, "**Summary** — Checkout is down.");
        let numbers = numbers.unwrap_or_default();
        assert_eq!(
            numbers.describe(),
            "Affected: 1240 requests, 1 service, 1 of 2 SLOs."
        );
        assert_eq!(
            numbers.to_json(),
            json!({
                "users": { "count": 1240, "counted": "requests" },
                "services": { "count": 1 },
                "slos": { "affected": 1, "total": 2 },
            })
        );
    }

    #[test]
    fn what_is_no_measurement_is_left_out() {
        let take = |body: &str| take_impact_numbers(&format!("R\n~~~ impact-numbers\n{body}\n~~~"));
        for body in [
            "{}",
            "not json",
            "{\"users\": {\"count\": 5}}",
            "{\"users\": {\"count\": -5, \"counted\": \"users\"}}",
            "{\"users\": {\"count\": \"5k\", \"counted\": \"users\"}}",
            "{\"users\": {\"count\": 5, \"counted\": \"machines\"}}",
            "{\"slos\": {\"affected\": 3, \"total\": 2}}",
            "{\"slos\": {\"affected\": 0, \"total\": 0}}",
            "{\"services\": {\"count\": 1e15}}",
        ] {
            assert_eq!(take(body), ("R".to_string(), None), "{body}");
        }
        // What was measured stays beside what was not.
        let (_, numbers) = take("{\"users\": {\"count\": 5}, \"services\": {\"count\": 2.4}}");
        assert_eq!(numbers.unwrap_or_default().services, Some(2));
    }

    #[test]
    fn other_blocks_and_answers_cut_short_are_kept_apart() {
        let untouched = "Run this:\n```bash\nkubectl get pods\n```\n";
        assert_eq!(
            take_impact_numbers(untouched),
            (untouched.to_string(), None)
        );
        // Cut short inside the block: the block still goes.
        assert_eq!(
            take_impact_numbers("R\n```impact-numbers\n{\"users\""),
            ("R".to_string(), None)
        );
    }
}
