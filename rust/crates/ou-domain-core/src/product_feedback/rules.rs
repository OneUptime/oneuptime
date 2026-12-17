//! The rules of asking people (Node's `Types/ProductFeedback/ProductFeedback.ts`,
//! issue #6832): what an answer may carry - and that nothing else is kept -
//! when OneUptime asks a question, and how the Admin Dashboard's Feedback
//! page sums the answers up.
//!
//! Five kinds of answer: `setup_flow` ("How easy was that?" at the end of a
//! guided setup, 1 to 5), `general` (Give feedback, what the person wrote),
//! `explanation` ("Was this clear?", thumbs), `check_in` (the first-week
//! check-in, yes or not yet) and `docs_page` ("Was this page helpful?",
//! which only the docs server keeps: the Dashboard can never post one).
//!
//! An answer carries the answer itself, the page as a route pattern with no
//! ids and the product version - nothing else: no person, no project, no
//! address ([`read_product_feedback_submission`]).

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use ou_config::js;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

/// How an answer was given (`ProductFeedbackKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProductFeedbackKind {
    /// "How easy was that?" at the end of a guided setup.
    SetupFlow,
    /// Give feedback.
    General,
    /// "Was this clear?" under an explanation.
    Explanation,
    /// The first-week check-in.
    CheckIn,
    /// "Was this page helpful?" on a docs page, where kept (#7209).
    DocsPage,
}

impl ProductFeedbackKind {
    /// Every kind an answer is kept as, in Node's order (`PRODUCT_FEEDBACK_KINDS`).
    pub const ALL: [Self; 5] = [
        Self::SetupFlow,
        Self::General,
        Self::Explanation,
        Self::CheckIn,
        Self::DocsPage,
    ];

    /// The kinds the Dashboard posts: every kind but a docs page's
    /// (`DASHBOARD_FEEDBACK_KINDS`).
    pub const DASHBOARD: [Self; 4] = [
        Self::SetupFlow,
        Self::General,
        Self::Explanation,
        Self::CheckIn,
    ];

    /// The kind as it is kept and sent.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SetupFlow => "setup_flow",
            Self::General => "general",
            Self::Explanation => "explanation",
            Self::CheckIn => "check_in",
            Self::DocsPage => "docs_page",
        }
    }

    /// The kind `value` names (`isProductFeedbackKind`), or none.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
}

/// How long an answer is kept, from when it was given (#7366).
pub const PRODUCT_FEEDBACK_RETENTION_IN_DAYS: i64 = 365;
/// What a person may write: a few sentences, not an essay.
pub const PRODUCT_FEEDBACK_DETAILS_MAX_LENGTH: usize = 2000;
/// A topic is a word the code chose: a setup's key, an explanation's.
pub const PRODUCT_FEEDBACK_TOPIC_MAX_LENGTH: usize = 100;
/// The longest page kept.
pub const PRODUCT_FEEDBACK_PAGE_MAX_LENGTH: usize = 200;
/// The longest product version kept.
pub const PRODUCT_FEEDBACK_VERSION_MAX_LENGTH: usize = 40;
/// The longest search the Admin Dashboard's list filters by.
pub const PRODUCT_FEEDBACK_SEARCH_MAX_LENGTH: usize = 200;
/// "How easy was that?": 1 is very hard...
pub const PRODUCT_FEEDBACK_LOWEST_SCORE: i64 = 1;
/// ... and 5 is very easy.
pub const PRODUCT_FEEDBACK_HIGHEST_SCORE: i64 = 5;
/// A score this low or lower is "hard" in the Admin Dashboard's summary.
pub const PRODUCT_FEEDBACK_HARD_SCORE: i64 = 2;
/// At most one question a week per person.
pub const FEEDBACK_QUESTION_GAP_DAYS: i64 = 7;
/// Details can be added to an answer this long after it was given.
pub const PRODUCT_FEEDBACK_DETAILS_WINDOW_MINUTES: i64 = 60;
/// The topic of the first-week check-in.
pub const CHECK_IN_TOPIC: &str = "first_week";
/// The most question keys a person's record keeps; the oldest go first.
pub const FEEDBACK_QUESTIONS_KEPT: usize = 100;
/// The days the Admin Dashboard's summary reads.
pub const PRODUCT_FEEDBACK_SUMMARY_DAYS: i64 = 90;
/// The Admin Dashboard's list's page, unless it asks for another.
pub const PRODUCT_FEEDBACK_LIST_PAGE_SIZE: i64 = 25;
/// The most answers one page of the list holds.
pub const PRODUCT_FEEDBACK_LIST_MAX_PAGE_SIZE: i64 = 100;

const MS_PER_DAY: i64 = 24 * 60 * 60 * 1000;

/// What Give feedback is about (`GiveFeedbackCategory`, #8893): the answer's topic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GiveFeedbackCategory {
    /// Something's broken.
    Broken,
    /// Confusing.
    Confusing,
    /// An idea.
    Idea,
    /// Anything else.
    Other,
}

impl GiveFeedbackCategory {
    /// In the order the dialog offers them (`GIVE_FEEDBACK_CATEGORIES`).
    pub const ALL: [Self; 4] = [Self::Broken, Self::Confusing, Self::Idea, Self::Other];

    /// The category as it is kept.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Broken => "broken",
            Self::Confusing => "confusing",
            Self::Idea => "idea",
            Self::Other => "other",
        }
    }

    /// Its name, as the dialog offers it and the team reads it
    /// (`GIVE_FEEDBACK_CATEGORY_TITLES`): English.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Broken => "Something's broken",
            Self::Confusing => "Confusing",
            Self::Idea => "Idea",
            Self::Other => "Other",
        }
    }

    /// The category `value` names exactly (`isGiveFeedbackCategory`).
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|category| category.as_str() == value)
    }

    /// A topic Give feedback was posted with, as a category: anything else -
    /// nothing, or where an older Dashboard said it was opened from ("help") -
    /// is Other (`toGiveFeedbackCategory`).
    pub fn of_topic(topic: &str) -> Self {
        Self::parse(&to_feedback_topic(topic)).unwrap_or(Self::Other)
    }

    /// Whether it signals friction a master admin should look at first
    /// (`NEEDS_ATTENTION_GIVE_FEEDBACK_CATEGORIES`).
    pub const fn needs_attention(self) -> bool {
        matches!(self, Self::Broken | Self::Confusing)
    }
}

/// The categories the "Needs attention" filter lists Give feedback by.
pub const NEEDS_ATTENTION_GIVE_FEEDBACK_CATEGORIES: [GiveFeedbackCategory; 2] = [
    GiveFeedbackCategory::Broken,
    GiveFeedbackCategory::Confusing,
];

/// What went wrong, for a no to "Was this page helpful?" (`DocsFeedbackReason`),
/// in the order the page offers them.
pub const DOCS_FEEDBACK_REASONS: [&str; 4] = ["unclear", "missing", "wrong", "not_found"];

/// Whether `value` is one of the docs page's reasons (`isDocsFeedbackReason`).
pub fn is_docs_feedback_reason(value: &str) -> bool {
    DOCS_FEEDBACK_REASONS.contains(&value)
}

// ---------------------------------------------------------------------------
// What an answer carries
// ---------------------------------------------------------------------------

/// A topic as it is kept (`toFeedbackTopic`): a word the code chose, lower
/// case, anything but a-z, 0-9, `_`, `.` and `-` as `_` (each UTF-16 code
/// unit of it, as JavaScript's regular expression replaces them), cut to
/// [`PRODUCT_FEEDBACK_TOPIC_MAX_LENGTH`].
pub fn to_feedback_topic(value: &str) -> String {
    let mut topic = String::new();
    for character in js::trim(value).to_lowercase().chars() {
        if character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || matches!(character, '_' | '.' | '-')
        {
            topic.push(character);
        } else {
            for _ in 0..character.len_utf16() {
                topic.push('_');
            }
        }
    }
    // Every character left is ASCII: one byte is one code unit.
    topic.truncate(PRODUCT_FEEDBACK_TOPIC_MAX_LENGTH);
    topic
}

/// The longest segment a page keeps as written: a word, not a value.
const PAGE_SEGMENT_MAX_LENGTH: usize = 40;

/// `^:[a-zA-Z][a-zA-Z0-9]*$`: a route parameter (`:projectId`).
fn is_route_parameter(segment: &str) -> bool {
    let Some(name) = segment.strip_prefix(':') else {
        return false;
    };
    let mut characters = name.chars();
    characters.next().is_some_and(|c| c.is_ascii_alphabetic())
        && characters.all(|c| c.is_ascii_alphanumeric())
}

/// `^[a-z][a-z-]*$`: a word of lower-case letters and hyphens.
fn is_plain_segment(segment: &str) -> bool {
    let mut characters = segment.chars();
    characters.next().is_some_and(|c| c.is_ascii_lowercase())
        && characters.all(|c| c.is_ascii_lowercase() || c == '-')
}

/// The page an answer was given on, as a route pattern with no ids or values
/// (`toFeedbackPage`): `/dashboard/:projectId/monitors/:id`. The query and
/// the fragment are dropped; a route parameter stays; a word of lower-case
/// letters and hyphens stays; anything else - an id, a number, a name, an
/// address, anything with a digit, a capital, a dot, an @ or an encoded
/// character - becomes `:id`. Anything that is not text is `/`.
pub fn to_feedback_page(value: Option<&Value>) -> String {
    let Some(Value::String(value)) = value else {
        return "/".to_string();
    };
    let path = value.split(['?', '#']).next().unwrap_or_default();
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| {
            if is_route_parameter(segment)
                || (segment.len() <= PAGE_SEGMENT_MAX_LENGTH && is_plain_segment(segment))
            {
                segment
            } else {
                ":id"
            }
        })
        .collect();
    // Every segment kept is ASCII: one byte is one code unit.
    let page = format!("/{}", segments.join("/"));
    if page.len() <= PRODUCT_FEEDBACK_PAGE_MAX_LENGTH {
        return page;
    }
    // Cut at a segment, never in the middle of one.
    let cut = &page[..PRODUCT_FEEDBACK_PAGE_MAX_LENGTH];
    let end = cut.rfind('/').unwrap_or(0).max(1);
    cut[..end].to_string()
}

/// The product version as written ("14.0.108"), or "" for anything else
/// (`toFeedbackVersion`).
pub fn to_feedback_version(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(version))
            if !version.is_empty()
                && version.len() <= PRODUCT_FEEDBACK_VERSION_MAX_LENGTH
                && version
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-')) =>
        {
            version.clone()
        }
        _ => String::new(),
    }
}

/// What a person wrote, trimmed and cut to the most it may be; none for
/// nothing (`toFeedbackDetails`).
pub fn to_feedback_details(value: Option<&Value>) -> Option<String> {
    let Some(Value::String(value)) = value else {
        return None;
    };
    let details = js::substring(js::trim(value), PRODUCT_FEEDBACK_DETAILS_MAX_LENGTH);
    (!details.is_empty()).then_some(details)
}

/// One answer, as it is kept: these fields and nothing else
/// (`ProductFeedbackSubmission`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductFeedbackSubmission {
    /// How it was given.
    pub kind: ProductFeedbackKind,
    /// What it is about.
    pub topic: String,
    /// 1 to 5, for "How easy was that?"; none for every other kind.
    pub score: Option<i16>,
    /// Thumbs up, or "Yes" to the check-in; none for a score or Give feedback.
    pub is_positive: Option<bool>,
    /// What the person wrote, if anything.
    pub details: Option<String>,
    /// The page, as a route with no ids.
    pub page: String,
    /// The product version.
    pub version: String,
}

/// A score of 1 to 5 as JSON carries it: a whole number (`isWholeScore`).
fn whole_score(value: Option<&Value>) -> Option<i16> {
    let number = value?.as_f64()?;
    let scores = PRODUCT_FEEDBACK_LOWEST_SCORE as f64..=PRODUCT_FEEDBACK_HIGHEST_SCORE as f64;
    (number.fract() == 0.0 && scores.contains(&number)).then_some(number as i16)
}

/// An answer as the Dashboard posts it, or a sentence that says what is wrong
/// with it (`readProductFeedbackSubmission`; the route answers 400 with it).
/// Each kind carries what it asks and nothing more: a setup's key and score,
/// Give feedback's words and what it is about, a thumb, the check-in's yes or
/// not yet. A docs page's answer is the docs server's to keep, never posted here.
pub fn read_product_feedback_submission(
    data: &Map<String, Value>,
) -> Result<ProductFeedbackSubmission, String> {
    let kind = data
        .get("kind")
        .and_then(Value::as_str)
        .and_then(ProductFeedbackKind::parse)
        .filter(|kind| ProductFeedbackKind::DASHBOARD.contains(kind));
    let Some(kind) = kind else {
        let kinds: Vec<&str> = ProductFeedbackKind::DASHBOARD
            .iter()
            .map(|kind| kind.as_str())
            .collect();
        return Err(format!(
            "Set kind to one of {}, then send the answer again.",
            kinds.join(", ")
        ));
    };
    let topic = match data.get("topic") {
        Some(Value::String(topic)) => to_feedback_topic(topic),
        _ => String::new(),
    };
    let base = ProductFeedbackSubmission {
        kind,
        topic,
        score: None,
        is_positive: None,
        details: to_feedback_details(data.get("details")),
        page: to_feedback_page(data.get("page")),
        version: to_feedback_version(data.get("version")),
    };
    match kind {
        ProductFeedbackKind::SetupFlow => {
            if base.topic.is_empty() {
                return Err("Name the guided setup in topic, then send the answer again.".into());
            }
            let Some(score) = whole_score(data.get("score")) else {
                return Err(format!(
                    "Set score to a whole number from {PRODUCT_FEEDBACK_LOWEST_SCORE} to {PRODUCT_FEEDBACK_HIGHEST_SCORE}, then send the answer again."
                ));
            };
            Ok(ProductFeedbackSubmission {
                score: Some(score),
                ..base
            })
        }
        ProductFeedbackKind::General => {
            if base.details.is_none() {
                return Err("Write what you want to tell us, then send it again.".into());
            }
            Ok(ProductFeedbackSubmission {
                topic: GiveFeedbackCategory::of_topic(&base.topic)
                    .as_str()
                    .to_string(),
                ..base
            })
        }
        ProductFeedbackKind::Explanation | ProductFeedbackKind::CheckIn => {
            let Some(is_positive) = data.get("isPositive").and_then(Value::as_bool) else {
                return Err("Set isPositive to true or false, then send the answer again.".into());
            };
            if kind == ProductFeedbackKind::CheckIn {
                return Ok(ProductFeedbackSubmission {
                    topic: CHECK_IN_TOPIC.to_string(),
                    is_positive: Some(is_positive),
                    ..base
                });
            }
            if base.topic.is_empty() {
                return Err("Name the explanation in topic, then send the answer again.".into());
            }
            // Thumbs carry no words.
            Ok(ProductFeedbackSubmission {
                details: None,
                is_positive: Some(is_positive),
                ..base
            })
        }
        ProductFeedbackKind::DocsPage => Err("A docs page's answer is kept by the docs.".into()),
    }
}

// ---------------------------------------------------------------------------
// Questions OneUptime asks
// ---------------------------------------------------------------------------

/// A question's key as the Dashboard posts it, or none for anything else
/// (`readFeedbackQuestionKey`): `setup_flow:<setup>` or `check_in:<project>`,
/// its topic already a topic as it is kept.
pub fn read_feedback_question_key(value: Option<&Value>) -> Option<String> {
    let Some(Value::String(value)) = value else {
        return None;
    };
    read_question_key(value)
}

fn read_question_key(value: &str) -> Option<String> {
    let (kind, topic) = value.split_once(':')?;
    // Only the questions OneUptime asks: a setup's, and the check-in.
    if kind != ProductFeedbackKind::SetupFlow.as_str()
        && kind != ProductFeedbackKind::CheckIn.as_str()
    {
        return None;
    }
    if topic.is_empty() || to_feedback_topic(topic) != topic {
        return None;
    }
    Some(format!("{kind}:{topic}"))
}

/// A time as JavaScript's `new Date(text)` reads the ones a record holds: an
/// ISO time with its offset, one without (read as UTC, the server's own), or a
/// day. Milliseconds since the epoch; none for text that is no time.
pub fn parse_js_date(text: &str) -> Option<i64> {
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Some(at.timestamp_millis());
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
        if let Ok(at) = NaiveDateTime::parse_from_str(text, format) {
            return Some(at.and_utc().timestamp_millis());
        }
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map(|at| at.and_utc().timestamp_millis())
}

/// A time as JavaScript's `toISOString` writes it: `2026-12-16T10:00:00.000Z`.
pub fn to_iso(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The questions a person was asked, read from their record
/// (`readAskedQuestions`): key to when, an ISO time. Anything that is not a
/// key and a time is dropped.
pub fn read_asked_questions(value: Option<&Value>) -> BTreeMap<String, String> {
    let Some(Value::Object(stored)) = value else {
        return BTreeMap::new();
    };
    stored
        .iter()
        .filter_map(|(key, when)| {
            let when = when.as_str()?;
            (read_question_key(key).as_deref() == Some(key.as_str())
                && parse_js_date(when).is_some())
            .then(|| (key.clone(), when.to_string()))
        })
        .collect()
}

/// The asked questions with one more, asked `now_ms`, keeping the newest
/// [`FEEDBACK_QUESTIONS_KEPT`] (`withAskedQuestion`).
pub fn with_asked_question(
    asked: &BTreeMap<String, String>,
    key: &str,
    now_ms: i64,
) -> Map<String, Value> {
    let mut entries: Vec<(String, String)> = asked
        .iter()
        .filter(|(asked_key, _)| asked_key.as_str() != key)
        .map(|(asked_key, when)| (asked_key.clone(), when.clone()))
        .collect();
    entries.push((key.to_string(), to_iso(now_ms)));
    let at = |when: &str| parse_js_date(when).unwrap_or(i64::MIN);
    entries.sort_by_key(|entry| std::cmp::Reverse(at(&entry.1)));
    entries
        .into_iter()
        .take(FEEDBACK_QUESTIONS_KEPT)
        .map(|(asked_key, when)| (asked_key, Value::String(when)))
        .collect()
}

/// Whether to ask a question now, and if not, why not (`FeedbackQuestionDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackQuestionDecision {
    /// Ask it.
    Ask,
    /// The server's master admins switched questions off.
    ServerOff,
    /// The person switched them off.
    PersonOff,
    /// This question was asked before.
    AlreadyAsked,
    /// The project has an open incident or alert: not now.
    IncidentOpen,
    /// Another question was asked in the last [`FEEDBACK_QUESTION_GAP_DAYS`] days.
    AskedRecently,
}

impl FeedbackQuestionDecision {
    /// The reason, as the answer says it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::ServerOff => "server_off",
            Self::PersonOff => "person_off",
            Self::AlreadyAsked => "already_asked",
            Self::IncidentOpen => "incident_open",
            Self::AskedRecently => "asked_recently",
        }
    }
}

/// What a question is decided on (`decideFeedbackQuestion`'s data).
#[derive(Debug, Clone)]
pub struct FeedbackQuestion<'a> {
    /// The question's key.
    pub key: &'a str,
    /// Whether the server asks at all.
    pub is_server_on: bool,
    /// Whether the person may be asked.
    pub is_person_on: bool,
    /// What they were asked, and when.
    pub asked: &'a BTreeMap<String, String>,
    /// Whether the project has an open incident or alert.
    pub is_incident_open: bool,
    /// Now, in milliseconds since the epoch.
    pub now_ms: i64,
}

/// Whether to ask a question now, and if not, why not
/// (`decideFeedbackQuestion`): the switches first, then once per person,
/// never during an incident, and at most one question a week.
pub fn decide_feedback_question(question: &FeedbackQuestion<'_>) -> FeedbackQuestionDecision {
    if !question.is_server_on {
        return FeedbackQuestionDecision::ServerOff;
    }
    if !question.is_person_on {
        return FeedbackQuestionDecision::PersonOff;
    }
    if question
        .asked
        .get(question.key)
        .is_some_and(|when| !when.is_empty())
    {
        return FeedbackQuestionDecision::AlreadyAsked;
    }
    if question.is_incident_open {
        return FeedbackQuestionDecision::IncidentOpen;
    }
    let gap_ms = FEEDBACK_QUESTION_GAP_DAYS * MS_PER_DAY;
    let asked_recently = question.asked.values().any(|when| {
        parse_js_date(when).is_some_and(|asked_at| question.now_ms - asked_at < gap_ms)
    });
    if asked_recently {
        return FeedbackQuestionDecision::AskedRecently;
    }
    FeedbackQuestionDecision::Ask
}

// ---------------------------------------------------------------------------
// The Admin Dashboard's summary
// ---------------------------------------------------------------------------

/// A number as JavaScript's `JSON.stringify` writes it: a whole one without
/// a fraction.
pub fn js_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// The fields the summary reads from each answer (`ProductFeedbackSummaryRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryRow {
    /// The kind as kept.
    pub kind: String,
    /// The topic, or "".
    pub topic: String,
    /// The score, when it has one.
    pub score: Option<i64>,
    /// The thumb or the check-in's answer, when it has one.
    pub is_positive: Option<bool>,
    /// Whether the person wrote something.
    pub has_details: bool,
}

/// The answers to one question (`ProductFeedbackTopicSummary`).
#[derive(Debug, Clone, PartialEq)]
pub struct TopicSummary {
    /// The kind.
    pub kind: String,
    /// The topic.
    pub topic: String,
    /// How many answers.
    pub answers: i64,
    /// For a setup: the average score, to one decimal.
    pub average_score: Option<f64>,
    /// For a setup: answers of [`PRODUCT_FEEDBACK_HARD_SCORE`] or lower.
    pub hard_answers: i64,
    /// Thumbs up / Yes.
    pub positive_answers: i64,
    /// Thumbs down / Not yet.
    pub negative_answers: i64,
    /// Answers the person wrote something with.
    pub answers_with_details: i64,
}

impl TopicSummary {
    /// As the summary answers it.
    pub fn to_json(&self) -> Value {
        json!({
            "kind": self.kind,
            "topic": self.topic,
            "answers": self.answers,
            "averageScore": self.average_score.map_or(Value::Null, js_number),
            "hardAnswers": self.hard_answers,
            "positiveAnswers": self.positive_answers,
            "negativeAnswers": self.negative_answers,
            "answersWithDetails": self.answers_with_details,
        })
    }
}

/// The share of `part` in `whole`, as JavaScript divides them.
fn share(part: i64, whole: i64) -> f64 {
    part as f64 / whole as f64
}

/// `a - b` of two numbers JavaScript's sort reads: before (negative), after
/// (positive) or the same (zero, or NaN).
fn order_of(difference: f64) -> std::cmp::Ordering {
    if difference < 0.0 {
        std::cmp::Ordering::Less
    } else if difference > 0.0 {
        std::cmp::Ordering::Greater
    } else {
        std::cmp::Ordering::Equal
    }
}

/// The answers, by question (`summarizeProductFeedback`): setups first
/// (hardest first, by average score), then the check-in, then explanations
/// (least clear first), then Give feedback. A docs page's answers are summed
/// up by page instead ([`summarize_docs_page_feedback`]).
pub fn summarize_product_feedback(rows: &[SummaryRow]) -> Vec<TopicSummary> {
    let mut summaries: Vec<(TopicSummary, i64, i64)> = Vec::new();
    let mut by_question: HashMap<String, usize> = HashMap::new();
    for row in rows {
        if row.kind == ProductFeedbackKind::DocsPage.as_str() {
            continue;
        }
        let key = format!("{}:{}", row.kind, row.topic);
        let index = *by_question.entry(key).or_insert_with(|| {
            summaries.push((
                TopicSummary {
                    kind: row.kind.clone(),
                    topic: row.topic.clone(),
                    answers: 0,
                    average_score: None,
                    hard_answers: 0,
                    positive_answers: 0,
                    negative_answers: 0,
                    answers_with_details: 0,
                },
                0,
                0,
            ));
            summaries.len() - 1
        });
        let Some((summary, score_total, score_count)) = summaries.get_mut(index) else {
            continue;
        };
        summary.answers += 1;
        if let Some(score) = row.score.filter(|score| {
            (PRODUCT_FEEDBACK_LOWEST_SCORE..=PRODUCT_FEEDBACK_HIGHEST_SCORE).contains(score)
        }) {
            *score_total += score;
            *score_count += 1;
            if score <= PRODUCT_FEEDBACK_HARD_SCORE {
                summary.hard_answers += 1;
            }
        }
        match row.is_positive {
            Some(true) => summary.positive_answers += 1,
            Some(false) => summary.negative_answers += 1,
            None => {}
        }
        if row.has_details {
            summary.answers_with_details += 1;
        }
    }
    let kind_order = [
        ProductFeedbackKind::SetupFlow.as_str(),
        ProductFeedbackKind::CheckIn.as_str(),
        ProductFeedbackKind::Explanation.as_str(),
        ProductFeedbackKind::General.as_str(),
    ];
    // `indexOf`: a kind of no known question first.
    let place = |kind: &str| -> i64 {
        kind_order
            .iter()
            .position(|known| *known == kind)
            .map_or(-1, |index| index as i64)
    };
    let mut summaries: Vec<TopicSummary> = summaries
        .into_iter()
        .map(|(mut summary, total, count)| {
            summary.average_score =
                (count > 0).then(|| ((total as f64 / count as f64) * 10.0).round() / 10.0);
            summary
        })
        .collect();
    summaries.sort_by(|a, b| {
        let by_kind = place(&a.kind).cmp(&place(&b.kind));
        if by_kind != std::cmp::Ordering::Equal {
            return by_kind;
        }
        if a.kind == ProductFeedbackKind::SetupFlow.as_str() {
            return order_of(a.average_score.unwrap_or(0.0) - b.average_score.unwrap_or(0.0));
        }
        if a.kind == ProductFeedbackKind::Explanation.as_str() {
            let by_share = order_of(
                share(b.negative_answers, b.answers) - share(a.negative_answers, a.answers),
            );
            return by_share.then_with(|| b.answers.cmp(&a.answers));
        }
        b.answers.cmp(&a.answers)
    });
    summaries
}

/// The fields the docs summary reads from each docs answer (`DocsPageFeedbackRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsPageRow {
    /// The page under /docs/: "monitor/website-monitor".
    pub page: String,
    /// Yes or no, when it says.
    pub is_helpful: Option<bool>,
    /// What went wrong, for a no.
    pub reason: Option<String>,
}

/// One docs page's answers (`DocsPageFeedbackSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsPageSummary {
    /// The page under /docs/.
    pub page: String,
    /// How many answers.
    pub answers: i64,
    /// How many were yes.
    pub helpful: i64,
    /// How many were no.
    pub not_helpful: i64,
    /// What went wrong, by how many noes said it, most first.
    pub reasons: Vec<(String, i64)>,
}

impl DocsPageSummary {
    /// As the summary answers it.
    pub fn to_json(&self) -> Value {
        let reasons: Vec<Value> = self
            .reasons
            .iter()
            .map(|(reason, answers)| json!({ "reason": reason, "answers": answers }))
            .collect();
        json!({
            "page": self.page,
            "answers": self.answers,
            "helpful": self.helpful,
            "notHelpful": self.not_helpful,
            "reasons": reasons,
        })
    }
}

/// Where a character of a docs page's address sorts, as `localeCompare` sorts
/// the ones such an address holds: punctuation first, then digits, then letters.
fn collation_weight(character: char) -> (u32, u32) {
    match character {
        '_' => (0, 0),
        '-' => (0, 1),
        '.' => (0, 2),
        '/' => (0, 3),
        '0'..='9' => (1, u32::from(character)),
        'a'..='z' => (2, u32::from(character)),
        'A'..='Z' => (2, u32::from(character.to_ascii_lowercase())),
        _ => (3, u32::from(character)),
    }
}

/// `a.localeCompare(b)` for docs pages' addresses.
fn locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
    a.chars()
        .map(collation_weight)
        .cmp(b.chars().map(collation_weight))
}

/// The docs pages people answered for, the ones that fail them first
/// (`summarizeDocsPageFeedback`): most noes first, then the larger share of
/// noes, then the most answers.
pub fn summarize_docs_page_feedback(rows: &[DocsPageRow]) -> Vec<DocsPageSummary> {
    let mut pages: Vec<(DocsPageSummary, HashMap<&'static str, i64>)> = Vec::new();
    let mut by_page: HashMap<String, usize> = HashMap::new();
    for row in rows {
        if row.page.is_empty() {
            continue;
        }
        let index = *by_page.entry(row.page.clone()).or_insert_with(|| {
            pages.push((
                DocsPageSummary {
                    page: row.page.clone(),
                    answers: 0,
                    helpful: 0,
                    not_helpful: 0,
                    reasons: Vec::new(),
                },
                HashMap::new(),
            ));
            pages.len() - 1
        });
        let Some((summary, reason_counts)) = pages.get_mut(index) else {
            continue;
        };
        summary.answers += 1;
        match row.is_helpful {
            Some(true) => summary.helpful += 1,
            Some(false) => {
                summary.not_helpful += 1;
                let reason = row
                    .reason
                    .as_deref()
                    .and_then(|reason| DOCS_FEEDBACK_REASONS.iter().find(|r| **r == reason));
                if let Some(reason) = reason {
                    *reason_counts.entry(reason).or_insert(0) += 1;
                }
            }
            None => {}
        }
    }
    let mut pages: Vec<DocsPageSummary> = pages
        .into_iter()
        .map(|(mut summary, reason_counts)| {
            let mut reasons: Vec<(String, i64)> = DOCS_FEEDBACK_REASONS
                .iter()
                .filter_map(|reason| {
                    reason_counts
                        .get(reason)
                        .map(|answers| ((*reason).to_string(), *answers))
                })
                .collect();
            reasons.sort_by_key(|reason| std::cmp::Reverse(reason.1));
            summary.reasons = reasons;
            summary
        })
        .collect();
    pages.sort_by(|a, b| {
        b.not_helpful
            .cmp(&a.not_helpful)
            .then_with(|| {
                order_of(share(b.not_helpful, b.answers) - share(a.not_helpful, a.answers))
            })
            .then_with(|| b.answers.cmp(&a.answers))
            .then_with(|| locale_compare(&a.page, &b.page))
    });
    pages
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = MS_PER_DAY;

    fn now() -> i64 {
        parse_js_date("2026-11-12T12:00:00.000Z").unwrap_or_default()
    }

    fn days_ago(days: f64) -> String {
        to_iso(now() - (days * DAY as f64) as i64)
    }

    fn read(body: Value) -> Result<ProductFeedbackSubmission, String> {
        match body {
            Value::Object(body) => read_product_feedback_submission(&body),
            _ => Err("not an object".into()),
        }
    }

    #[test]
    fn the_page_an_answer_carries_is_a_route_with_no_ids() {
        let page = |value: &str| to_feedback_page(Some(&json!(value)));
        assert_eq!(
            page("/dashboard/:projectId/monitors/:id"),
            "/dashboard/:projectId/monitors/:id"
        );
        assert_eq!(
            page("/dashboard/10000000-0000-4000-8000-000000006831/monitors/50000000-0000-4000-8000-000000000001/criteria?tab=2#top"),
            "/dashboard/:id/monitors/:id/criteria"
        );
        assert_eq!(
            page("/dashboard/x/incidents/42/ada@example.com/My%20Monitor/www.acme.com/Acme/v2"),
            "/dashboard/x/incidents/:id/:id/:id/:id/:id/:id"
        );
        assert_eq!(
            page("/dashboard/on-call-duty/policies"),
            "/dashboard/on-call-duty/policies"
        );
        assert_eq!(
            page(&format!("/dashboard/{}", "a".repeat(41))),
            "/dashboard/:id"
        );
        assert_eq!(to_feedback_page(None), "/");
        assert_eq!(to_feedback_page(Some(&json!(42))), "/");
        assert_eq!(to_feedback_page(Some(&json!({ "path": "/x" }))), "/");
        assert_eq!(page(""), "/");
        let long = page(&format!("/{}", vec!["segment"; 40].join("/")));
        assert!(long.len() <= PRODUCT_FEEDBACK_PAGE_MAX_LENGTH, "{long}");
        assert!(long.ends_with("/segment"), "{long}");
    }

    #[test]
    fn the_version_the_topic_and_the_words() {
        let version = |value: Value| to_feedback_version(Some(&value));
        assert_eq!(version(json!("14.0.108")), "14.0.108");
        assert_eq!(version(json!("14.0.108-rc.1+build")), "14.0.108-rc.1+build");
        assert_eq!(version(json!("14.0 <script>")), "");
        assert_eq!(version(json!("1".repeat(41))), "");
        assert_eq!(version(json!(14)), "");

        assert_eq!(to_feedback_topic("Website Down!"), "website_down_");
        assert_eq!(
            to_feedback_topic("term.on-call-policy"),
            "term.on-call-policy"
        );
        assert_eq!(
            to_feedback_topic(&"x".repeat(200)).len(),
            PRODUCT_FEEDBACK_TOPIC_MAX_LENGTH
        );
        // A character past the BMP is two code units, so two underscores.
        assert_eq!(to_feedback_topic("a😀"), "a__");

        let details = |value: Value| to_feedback_details(Some(&value));
        assert_eq!(
            details(json!("  hard to find  ")).as_deref(),
            Some("hard to find")
        );
        assert_eq!(details(json!("   ")), None);
        assert_eq!(to_feedback_details(None), None);
        assert_eq!(
            details(json!("x".repeat(5000))).map(|d| d.len()),
            Some(PRODUCT_FEEDBACK_DETAILS_MAX_LENGTH)
        );
        assert_eq!(
            ProductFeedbackKind::parse("setup_flow"),
            Some(ProductFeedbackKind::SetupFlow)
        );
        assert_eq!(ProductFeedbackKind::parse("nps"), None);
    }

    #[test]
    fn an_answer_is_kept_with_its_own_fields_and_nothing_else() -> Result<(), String> {
        assert_eq!(
            read(json!({
                "kind": "general",
                "details": "I could not find where to add a phone number.",
                "page": "/dashboard/10000000-0000-4000-8000-000000006831/home",
                "version": "14.0.108",
                "userId": "40000000-0000-4000-8000-000000000001",
                "email": "ada@example.com",
            }))?,
            ProductFeedbackSubmission {
                kind: ProductFeedbackKind::General,
                topic: "other".into(),
                score: None,
                is_positive: None,
                details: Some("I could not find where to add a phone number.".into()),
                page: "/dashboard/:id/home".into(),
                version: "14.0.108".into(),
            }
        );
        assert_eq!(
            read(json!({
                "kind": "setup_flow", "topic": "website_down", "score": 2,
                "page": "/dashboard/:projectId/monitors/setup", "version": "14.0.108",
            }))?,
            ProductFeedbackSubmission {
                kind: ProductFeedbackKind::SetupFlow,
                topic: "website_down".into(),
                score: Some(2),
                is_positive: None,
                details: None,
                page: "/dashboard/:projectId/monitors/setup".into(),
                version: "14.0.108".into(),
            }
        );
        for score in [json!(0), json!(6), json!(2.5), json!("3"), Value::Null] {
            assert!(
                read(json!({ "kind": "setup_flow", "topic": "website_down", "score": score }))
                    .is_err(),
                "{score}"
            );
        }
        assert_eq!(
            read(json!({ "kind": "setup_flow", "topic": "website_down", "score": 3.0 }))?.score,
            Some(3)
        );
        assert_eq!(
            read(json!({ "kind": "setup_flow", "score": 3 })),
            Err("Name the guided setup in topic, then send the answer again.".into())
        );
        assert_eq!(
            read(json!({ "kind": "general", "details": "  " })),
            Err("Write what you want to tell us, then send it again.".into())
        );
        for category in GiveFeedbackCategory::ALL {
            assert_eq!(
                read(
                    json!({ "kind": "general", "topic": category.as_str(), "details": "Words." })
                )?
                .topic,
                category.as_str()
            );
        }
        assert_eq!(
            read(json!({ "kind": "general", "topic": "Broken", "details": "Words." }))?.topic,
            "broken"
        );
        for topic in [
            json!("help"),
            json!("phone_menu"),
            json!("bug"),
            Value::Null,
        ] {
            assert_eq!(
                read(json!({ "kind": "general", "topic": topic, "details": "Words." }))?.topic,
                "other"
            );
        }
        assert_eq!(
            read(json!({
                "kind": "explanation", "topic": "term.criteria", "isPositive": false,
                "details": "should be dropped", "score": 4,
            }))?,
            ProductFeedbackSubmission {
                kind: ProductFeedbackKind::Explanation,
                topic: "term.criteria".into(),
                score: None,
                is_positive: Some(false),
                details: None,
                page: "/".into(),
                version: String::new(),
            }
        );
        let check_in =
            read(json!({ "kind": "check_in", "topic": "anything", "isPositive": false }))?;
        assert_eq!(
            (
                check_in.topic.as_str(),
                check_in.is_positive,
                check_in.score
            ),
            (CHECK_IN_TOPIC, Some(false), None)
        );
        assert_eq!(
            read(json!({ "kind": "check_in" })),
            Err("Set isPositive to true or false, then send the answer again.".into())
        );
        for body in [
            json!({}),
            json!({ "kind": "nps" }),
            json!({ "kind": "docs_page" }),
        ] {
            assert_eq!(
                read(body),
                Err("Set kind to one of setup_flow, general, explanation, check_in, then send the answer again.".into())
            );
        }
        Ok(())
    }

    #[test]
    fn only_the_questions_oneuptime_asks_are_keys() {
        let key = |value: Value| read_feedback_question_key(Some(&value));
        assert_eq!(
            key(json!("setup_flow:website_down")).as_deref(),
            Some("setup_flow:website_down")
        );
        assert_eq!(
            key(json!("check_in:10000000-0000-4000-8000-000000006831")).as_deref(),
            Some("check_in:10000000-0000-4000-8000-000000006831")
        );
        for refused in [
            json!("general:help"),
            json!("explanation:how_oneuptime_works"),
            json!("setup_flow:"),
            json!("setup_flow:Website Down"),
            json!("setup_flow"),
            json!(7),
            Value::Null,
        ] {
            assert_eq!(key(refused.clone()), None, "{refused}");
        }
    }

    #[test]
    fn a_persons_asked_questions_keep_only_keys_with_dates() {
        let asked = read_asked_questions(Some(&json!({
            "setup_flow:website_down": days_ago(3.0),
            "general:help": days_ago(1.0),
            "setup_flow:on_call": "not a date",
            "check_in:abc": 4,
        })));
        assert_eq!(
            asked,
            BTreeMap::from([("setup_flow:website_down".to_string(), days_ago(3.0))])
        );
        assert!(read_asked_questions(None).is_empty());
        assert!(read_asked_questions(Some(&json!([]))).is_empty());
    }

    #[test]
    fn a_new_question_is_added_and_only_the_newest_are_kept() {
        let asked: BTreeMap<String, String> = (0..FEEDBACK_QUESTIONS_KEPT + 5)
            .map(|index| {
                (
                    format!("setup_flow:setup_{index}"),
                    days_ago(400.0 - index as f64),
                )
            })
            .collect();
        let kept = with_asked_question(&asked, "setup_flow:website_down", now());
        assert_eq!(kept.len(), FEEDBACK_QUESTIONS_KEPT);
        assert_eq!(
            kept.get("setup_flow:website_down"),
            Some(&json!("2026-11-12T12:00:00.000Z"))
        );
        assert!(!kept.contains_key("setup_flow:setup_0"));
    }

    #[test]
    fn when_oneuptime_asks_a_question() {
        let none = BTreeMap::new();
        let decide = |is_server_on: bool,
                      is_person_on: bool,
                      asked: &BTreeMap<String, String>,
                      is_incident_open: bool| {
            decide_feedback_question(&FeedbackQuestion {
                key: "setup_flow:website_down",
                is_server_on,
                is_person_on,
                asked,
                is_incident_open,
                now_ms: now(),
            })
        };
        assert_eq!(
            decide(true, true, &none, false),
            FeedbackQuestionDecision::Ask
        );
        assert_eq!(
            decide(false, true, &none, false),
            FeedbackQuestionDecision::ServerOff
        );
        assert_eq!(
            decide(true, false, &none, false),
            FeedbackQuestionDecision::PersonOff
        );
        let long_ago = BTreeMap::from([("setup_flow:website_down".to_string(), days_ago(300.0))]);
        assert_eq!(
            decide(true, true, &long_ago, false),
            FeedbackQuestionDecision::AlreadyAsked
        );
        assert_eq!(
            decide(true, true, &none, true),
            FeedbackQuestionDecision::IncidentOpen
        );
        let six_days = BTreeMap::from([("setup_flow:on_call".to_string(), days_ago(6.9))]);
        assert_eq!(
            decide(true, true, &six_days, false),
            FeedbackQuestionDecision::AskedRecently
        );
        let a_week = BTreeMap::from([("setup_flow:on_call".to_string(), days_ago(7.0))]);
        assert_eq!(
            decide(true, true, &a_week, false),
            FeedbackQuestionDecision::Ask
        );
        let yesterday = BTreeMap::from([("setup_flow:website_down".to_string(), days_ago(1.0))]);
        assert_eq!(
            decide(false, false, &yesterday, true),
            FeedbackQuestionDecision::ServerOff
        );
        assert_eq!(
            decide(true, false, &yesterday, false),
            FeedbackQuestionDecision::PersonOff
        );
    }

    #[test]
    fn times_are_read_and_written_as_javascript_does() {
        assert_eq!(parse_js_date("2026-11-12T12:00:00.000Z"), Some(now()));
        assert_eq!(parse_js_date("2026-11-12T12:00:00Z"), Some(now()));
        assert_eq!(parse_js_date("2026-11-12T13:00:00+01:00"), Some(now()));
        assert_eq!(parse_js_date("2026-11-12T12:00:00"), Some(now()));
        assert_eq!(
            parse_js_date("2026-11-12"),
            Some(now() - 12 * 60 * 60 * 1000)
        );
        assert_eq!(parse_js_date("yesterday"), None);
        assert_eq!(to_iso(now()), "2026-11-12T12:00:00.000Z");
    }

    fn row(
        kind: &str,
        topic: &str,
        score: Option<i64>,
        is_positive: Option<bool>,
        has_details: bool,
    ) -> SummaryRow {
        SummaryRow {
            kind: kind.into(),
            topic: topic.into(),
            score,
            is_positive,
            has_details,
        }
    }

    #[test]
    fn the_summary_puts_setups_first_hardest_first_then_the_check_in_explanations_and_give_feedback(
    ) {
        let summary = summarize_product_feedback(&[
            row("setup_flow", "on_call", Some(5), None, false),
            row("setup_flow", "website_down", Some(1), None, true),
            row("setup_flow", "website_down", Some(4), None, false),
            row("general", "help", None, None, true),
            row("explanation", "term.criteria", None, Some(false), false),
            row(
                "explanation",
                "how_oneuptime_works",
                None,
                Some(true),
                false,
            ),
            row("check_in", "first_week", None, Some(false), true),
            row(
                "docs_page",
                "monitor/website-monitor",
                None,
                Some(false),
                false,
            ),
        ]);
        let order: Vec<String> = summary
            .iter()
            .map(|row| format!("{}:{}", row.kind, row.topic))
            .collect();
        assert_eq!(
            order,
            vec![
                "setup_flow:website_down",
                "setup_flow:on_call",
                "check_in:first_week",
                "explanation:term.criteria",
                "explanation:how_oneuptime_works",
                "general:help",
            ]
        );
        assert_eq!(
            summary[0].to_json(),
            json!({
                "kind": "setup_flow", "topic": "website_down", "answers": 2,
                "averageScore": 2.5, "hardAnswers": 1, "positiveAnswers": 0,
                "negativeAnswers": 0, "answersWithDetails": 1,
            })
        );
        assert_eq!(summary[1].to_json()["averageScore"], json!(5));
        assert_eq!(summary[3].to_json()["averageScore"], Value::Null);
        assert_eq!(summary[3].negative_answers, 1);
        assert_eq!(
            (summary[2].negative_answers, summary[2].answers_with_details),
            (1, 1)
        );
        assert!(summarize_product_feedback(&[]).is_empty());
        // Averages to one decimal, rounding as JavaScript does.
        let thirds = summarize_product_feedback(&[
            row("setup_flow", "x", Some(1), None, false),
            row("setup_flow", "x", Some(1), None, false),
            row("setup_flow", "x", Some(2), None, false),
        ]);
        assert_eq!(thirds[0].average_score, Some(1.3));
    }

    #[test]
    fn docs_pages_are_summed_up_by_page_those_that_fail_people_first() {
        let docs = |page: &str, is_helpful: Option<bool>, reason: Option<&str>| DocsPageRow {
            page: page.into(),
            is_helpful,
            reason: reason.map(str::to_string),
        };
        let pages = summarize_docs_page_feedback(&[
            docs("monitor/website-monitor", Some(false), Some("missing")),
            docs("monitor/website-monitor", Some(false), Some("wrong")),
            docs("monitor/website-monitor", Some(false), Some("missing")),
            docs("monitor/website-monitor", Some(true), None),
            docs("status-page/overview", Some(false), Some("not_found")),
            docs("on-call/policies", Some(true), Some("missing")),
            docs("", Some(false), None),
            docs("alerts/overview", Some(false), Some("made_up")),
        ]);
        let order: Vec<&str> = pages.iter().map(|page| page.page.as_str()).collect();
        assert_eq!(
            order,
            vec![
                "monitor/website-monitor",
                "alerts/overview",
                "status-page/overview",
                "on-call/policies",
            ]
        );
        assert_eq!(
            pages[0].to_json(),
            json!({
                "page": "monitor/website-monitor", "answers": 4, "helpful": 1, "notHelpful": 3,
                "reasons": [{ "reason": "missing", "answers": 2 }, { "reason": "wrong", "answers": 1 }],
            })
        );
        // A yes carries no reason, and a reason the page never offers is none.
        assert!(pages[3].reasons.is_empty());
        assert!(pages[1].reasons.is_empty());
    }
}
