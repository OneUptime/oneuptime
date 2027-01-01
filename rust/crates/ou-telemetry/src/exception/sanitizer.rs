//! What two texts of one error differ in, taken out of them (Node's `ExceptionSanitizer.ts`): ids,
//! addresses, times and numbers become a placeholder each. Every fingerprint is made of what this
//! leaves, so nothing here may change: each pattern is Node's, matched as JavaScript does.

use crate::js_pattern::JsPattern;
use ou_config::js::is_whitespace;
use std::sync::OnceLock;

/// What ends a line to JavaScript.
const LINE_ENDS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

/// One replacement: `text.replace(pattern, to)`.
struct Fold {
    pattern: JsPattern,
    to: &'static str,
    /// Whether a match counts with this character after it, none at the end of the text: what
    /// Node's pattern looks ahead for.
    before: fn(Option<char>) -> bool,
    /// A character that each match has, where it pays to look for that first.
    has: Option<char>,
}

impl Fold {
    fn new(source: &str, flags: &str, to: &'static str) -> Self {
        Self {
            pattern: JsPattern::new(source, flags),
            to,
            before: |_| true,
            has: None,
        }
    }

    fn of(&self, text: String) -> String {
        if self.has.is_some_and(|character| !text.contains(character)) {
            return text;
        }
        let to = |_: &str, next| (self.before)(next).then_some(self.to);
        self.pattern.replace_all(text, to)
    }
}

fn folded(text: &str, folds: &[Fold]) -> String {
    folds
        .iter()
        .fold(text.to_string(), |text, fold| fold.of(text))
}

/// What [`normalize_exception_text`] replaces in a whole text, in Node's order, the more specific
/// before the generic.
fn values() -> &'static [Fold] {
    static VALUES: OnceLock<Vec<Fold>> = OnceLock::new();
    VALUES.get_or_init(|| {
        vec![
            Fold::new(
                r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}",
                "gi",
                "<UUID>",
            ),
            Fold::new(r"\b[0-9a-f]{24}\b", "gi", "<OBJECT_ID>"),
            Fold::new(
                r"\b(?:sub|cus|pi|ch|pm|card|price|prod|inv|txn|evt|req|acct|payout|ba|btok|src|tok|seti|si|cs|link|file|dp|icr|ii|il|is|isci|mbur|or|po|qt|rcpt|re|refund|sku|tax|txi|tr|us|wh)_[A-Za-z0-9]{10,32}\b",
                "g",
                "<STRIPE_ID>",
            ),
            Fold::new(r"\b[a-z]{2,10}_[A-Za-z0-9]{8,}\b", "g", "<SERVICE_ID>"),
            Fold::new(
                r"\beyJ[A-Za-z0-9_-]*\.eyJ[A-Za-z0-9_-]*\.[A-Za-z0-9_-]+\b",
                "g",
                "<JWT>",
            ),
            Fold::new(r"\b[A-Za-z0-9+/]{40,}={0,2}\b", "g", "<BASE64>"),
            Fold::new(
                r"\b\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}\b",
                "g",
                "<IP>",
            ),
            Fold::new(
                r"\b(?:[0-9a-fA-F]{1,4}:){7}[0-9a-fA-F]{1,4}\b",
                "g",
                "<IPV6>",
            ),
            // Only right after a word: `ECONNREFUSED ::1:5432` keeps its address.
            Fold::new(r"\b::1\b", "g", "<IPV6>"),
            // It takes longer than the others together, and few texts have an address.
            Fold {
                has: Some('@'),
                ..Fold::new(
                    r"\b[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9.-]{1,253}\.[A-Z|a-z]{2,63}\b",
                    "g",
                    "<EMAIL>",
                )
            },
            Fold {
                before: |next| {
                    next.is_none_or(|c| matches!(c, '/' | '?' | '#' | '\'' | '"') || is_whitespace(c))
                },
                ..Fold::new(r"\/[0-9a-f]{8,}", "gi", "/<ID>")
            },
            Fold::new(
                r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?",
                "g",
                "<TIMESTAMP>",
            ),
            Fold::new(r"\b1[0-9]{9,12}\b", "g", "<TIMESTAMP>"),
            Fold::new(r"\b\d{4}[-/]\d{2}[-/]\d{2}\b", "g", "<DATE>"),
            Fold::new(r"\b\d{2}[-/]\d{2}[-/]\d{4}\b", "g", "<DATE>"),
            Fold::new(r"\b\d{2}:\d{2}(?::\d{2})?\b", "g", "<TIME>"),
            Fold::new(r"\b0x[0-9a-fA-F]+\b", "g", "<MEMORY_ADDR>"),
            Fold::new(
                r#"\bsession[_-]?id[=:\s]*['"]?[A-Za-z0-9_-]+['"]?"#,
                "gi",
                "session_id=<SESSION>",
            ),
            Fold::new(
                r#"\brequest[_-]?id[=:\s]*['"]?[A-Za-z0-9_-]+['"]?"#,
                "gi",
                "request_id=<REQUEST>",
            ),
            Fold::new(
                r#"\bcorrelation[_-]?id[=:\s]*['"]?[A-Za-z0-9_-]+['"]?"#,
                "gi",
                "correlation_id=<CORRELATION>",
            ),
            Fold::new(
                r#"\btransaction[_-]?id[=:\s]*['"]?[A-Za-z0-9_-]+['"]?"#,
                "gi",
                "transaction_id=<TRANSACTION>",
            ),
            Fold::new(r"\b[0-9a-f]{8,}\b", "gi", "<HEX_ID>"),
            Fold::new(r"'[A-Za-z0-9_-]{16,}'", "g", "'<ID>'"),
            Fold::new(r#""[A-Za-z0-9_-]{16,}""#, "g", "\"<ID>\""),
            Fold {
                before: |next| next.is_none_or(|c| c == '/' || is_whitespace(c)),
                ..Fold::new(r":\d{4,5}", "g", ":<PORT>")
            },
        ]
    })
}

/// What it replaces after the line and column that end a line.
fn numbers() -> &'static [Fold] {
    static NUMBERS: OnceLock<Vec<Fold>> = OnceLock::new();
    NUMBERS.get_or_init(|| {
        vec![
            Fold::new(r"\bPID[:\s]*\d+\b", "gi", "PID:<PID>"),
            Fold::new(r"\bTID[:\s]*\d+\b", "gi", "TID:<TID>"),
            Fold::new(r#"\bid[=:\s]*['"]?\d+['"]?"#, "gi", "id=<ID>"),
            Fold::new(r"\b\d{7,}\b", "g", "<NUMBER>"),
        ]
    })
}

/// `text.replace(/:\d+:\d+\)?$/gm, ":<LINE>:<COL>)")`, line by line.
fn fold_lines_and_columns(text: &str) -> String {
    static AT_THE_END: OnceLock<JsPattern> = OnceLock::new();
    let at_the_end = AT_THE_END.get_or_init(|| JsPattern::new(r":\d+:\d+\)?$", "g"));
    let folded = text.split_inclusive(LINE_ENDS).map(|line| {
        let words = line.trim_end_matches(LINE_ENDS);
        let to = |_: &str, _| Some(":<LINE>:<COL>)");
        at_the_end.replace_all(words.to_string(), to) + &line[words.len()..]
    });
    folded.collect()
}

/// `text` with a placeholder for each value that differs from one occurrence of an error to the
/// next (`normalizeExceptionText`).
pub fn normalize_exception_text(text: &str) -> String {
    folded(&fold_lines_and_columns(&folded(text, values())), numbers())
}

/// What grouping v3 takes out of a normalized message besides (`foldSeparatedNumbers`): the
/// numbers people write with separators, of a card, of a US social security number and of a North
/// American phone.
pub fn fold_separated_numbers_v3(normalized: &str) -> String {
    static FOLDS: OnceLock<Vec<Fold>> = OnceLock::new();
    let folds = FOLDS.get_or_init(|| {
        vec![
            Fold::new(r"\b(?:\d{4}[-\s]?){3}\d{4}\b", "g", "<CARD>"),
            Fold::new(r"\b\d{3}-\d{2}-\d{4}\b", "g", "<SSN>"),
            Fold::new(
                r"(?<![\w+(])(?:\+?1[-.\s]?)?(?:\(\d{3}\)[-.\s]?|\d{3}[-.\s]?)\d{3}[-.\s]?\d{4}(?!\w)",
                "g",
                "<PHONE>",
            ),
        ]
    });
    folded(normalized, folds)
}

/// What grouping v4 takes out of what v3 left (`foldSeparatedNumbersV4`): a card of 15 or 19
/// digits and an international phone number.
pub fn fold_separated_numbers_v4(v3_text: &str) -> String {
    static CARDS: OnceLock<Vec<Fold>> = OnceLock::new();
    static PHONE: OnceLock<JsPattern> = OnceLock::new();
    let cards = CARDS.get_or_init(|| {
        vec![
            Fold::new(r"\b\d{4}[-\s]?\d{6}[-\s]?\d{5}\b", "g", "<CARD>"),
            Fold::new(r"<CARD>[-\s]\d{3}\b", "g", "<CARD>"),
        ]
    });
    let phone = PHONE.get_or_init(|| {
        JsPattern::new(
            r"(?<![\w+])(?:\(\+[1-9]\d{0,2}\)|\+[1-9]\d{0,2})(?:[ \u00A0-]?\(\d{1,4}\)\d{0,6}|[ \u00A0-](?:\d{1,6}|<PHONE>|<NUMBER>|<HEX_ID>))+",
            "g",
        )
    });
    phone.replace_all(folded(v3_text, cards), |candidate, next| {
        is_international_phone_number(candidate, next).then_some("<PHONE>")
    })
}

/// Whether what the pattern found is a whole phone number (`isInternationalPhoneNumber`): it does
/// not run on into a word or a placeholder, a placeholder is its last group, only its first group
/// is a single digit, and it has 8 to 15 digits, a placeholder counted at the fewest it holds.
fn is_international_phone_number(candidate: &str, next: Option<char>) -> bool {
    static GROUP: OnceLock<JsPattern> = OnceLock::new();
    let group = GROUP
        .get_or_init(|| JsPattern::new(r"\(\d{1,4}\)\d{0,6}|<PHONE>|<NUMBER>|<HEX_ID>|\d+", "g"));
    if next.is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '<')) {
        return false;
    }
    let (_, number) = candidate.split_once('+').unwrap_or_default();
    let after_country = number.trim_start_matches(|c: char| c.is_ascii_digit());
    let groups = group.all_in(after_country);
    let mut digits = number.len() - after_country.len();
    for (index, group) in groups.iter().enumerate() {
        let is_last = index + 1 == groups.len();
        digits += match *group {
            "<PHONE>" if is_last => 10,
            "<NUMBER>" if is_last => 7,
            "<HEX_ID>" if is_last => 8,
            _ => {
                let of_group = group.bytes().filter(u8::is_ascii_digit).count();
                let is_alone = index > 0 && !group.starts_with('(') && of_group < 2;
                if group.starts_with('<') || is_alone {
                    return false;
                }
                of_group
            }
        };
    }
    !groups.is_empty() && (8..=15).contains(&digits)
}
