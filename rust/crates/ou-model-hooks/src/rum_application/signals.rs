//! What counts as frustration in an application's recordings, as it is stored
//! (`SessionReplayFrustrationSettingsValidation`): every rule and number there, names and
//! matches trimmed, an id on every signal. The recorders leave out what they cannot follow
//! without a word; here it is refused in words that name the rule or the signal.

use super::{page_paths, Checked};
use crate::js;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The longest text a signal matches, but for an event's name (`track()` cuts it).
pub(super) const MAX_MATCH_LENGTH: usize = 200;
const MAX_EVENT_NAME_LENGTH: usize = 64;
/// The signals of its own an application has at most, and their longest name and id.
const MAX_SIGNALS: usize = 20;
const MAX_NAME_LENGTH: usize = 40;
const MAX_ID_LENGTH: usize = 64;
/// The elements a click rule ignores at most, and the longest selector.
const MAX_IGNORED_SELECTORS: usize = 20;
const MAX_SELECTOR_LENGTH: usize = 200;

/// The names of the signals every application has.
const BUILT_IN_SIGNALS: [&str; 7] = [
    "rage click",
    "rage clicks",
    "dead click",
    "dead clicks",
    "error click",
    "error clicks",
    "refresh rage",
];

/// The range of a rule's number, and what it is when it is left out
/// (`SESSION_REPLAY_FRUSTRATION_LIMITS`).
struct NumberLimit {
    min: i64,
    max: i64,
    default: i64,
}

impl NumberLimit {
    const fn new(min: i64, max: i64, default: i64) -> Self {
        Self { min, max, default }
    }
}

const RAGE_CLICK_COUNT: NumberLimit = NumberLimit::new(3, 10, 3);
const RAGE_CLICK_WINDOW_MS: NumberLimit = NumberLimit::new(300, 5_000, 1_000);
const RAGE_CLICK_RADIUS_PX: NumberLimit = NumberLimit::new(5, 200, 30);
const DEAD_CLICK_TIMEOUT_MS: NumberLimit = NumberLimit::new(500, 10_000, 3_000);
const ERROR_CLICK_WINDOW_MS: NumberLimit = NumberLimit::new(100, 5_000, 1_000);
const REFRESH_RAGE_RELOADS: NumberLimit = NumberLimit::new(2, 10, 3);
const REFRESH_RAGE_WINDOW_SECONDS: NumberLimit = NumberLimit::new(10, 600, 60);

/// What a signal of the application's own reacts to (`SessionReplayCustomSignalTrigger`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trigger {
    Click,
    Tap,
    Page,
    Event,
    Error,
}

impl Trigger {
    const ALL: [Self; 5] = [Self::Click, Self::Tap, Self::Page, Self::Event, Self::Error];

    fn as_str(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::Tap => "tap",
            Self::Page => "page",
            Self::Event => "event",
            Self::Error => "error",
        }
    }

    fn read(value: Option<&Value>) -> Option<Self> {
        let written = value?.as_str()?;
        Self::ALL.into_iter().find(|t| t.as_str() == written)
    }
}

/// One part of the settings: an object, or nothing, which leaves every default.
struct Part<'a>(Option<&'a Map<String, Value>>);

impl<'a> Part<'a> {
    fn read(value: Option<&'a Value>, what: &str) -> Checked<Self> {
        match value {
            None | Some(Value::Null) => Ok(Self(None)),
            Some(Value::Object(fields)) => Ok(Self(Some(fields))),
            Some(_) => Err(format!("{what} must be an object.")),
        }
    }

    fn get(&self, field: &str) -> Option<&'a Value> {
        self.0.and_then(|fields| fields.get(field))
    }

    /// A text without the spaces around it; empty for anything else.
    fn text(&self, field: &str) -> &'a str {
        js::trim(self.get(field).and_then(Value::as_str).unwrap_or_default())
    }

    /// On, unless it says so.
    fn switch(&self, field: &str, what: &str) -> Checked<bool> {
        self.get(field).map_or(Ok(true), |value| {
            value
                .as_bool()
                .ok_or_else(|| format!("{what} must be true or false."))
        })
    }

    fn number(&self, field: &str, limit: &NumberLimit, what: &str) -> Checked<i64> {
        let Some(value) = self.get(field) else {
            return Ok(limit.default);
        };
        value
            .as_f64()
            .filter(|number| number.fract() == 0.0)
            .map(|number| number as i64)
            .filter(|number| (limit.min..=limit.max).contains(number))
            .ok_or_else(|| {
                format!(
                    "{what} must be a whole number from {} to {}.",
                    limit.min, limit.max
                )
            })
    }

    /// The elements whose clicks a rule never counts.
    fn selectors(&self, field: &str, what: &str) -> Checked<Vec<&'a str>> {
        let no_list = || format!("{what} must be a list of CSS selectors.");
        let entries = match self.get(field) {
            None | Some(Value::Null) => return Ok(Vec::new()),
            Some(Value::Array(entries)) => entries,
            Some(_) => return Err(no_list()),
        };
        if entries.len() > MAX_IGNORED_SELECTORS {
            return Err(format!(
                "{what}: list at most {MAX_IGNORED_SELECTORS} selectors."
            ));
        }
        let mut selectors = Vec::new();
        for entry in entries {
            let selector = js::trim(entry.as_str().ok_or_else(no_list)?);
            if js::length(selector) > MAX_SELECTOR_LENGTH {
                return Err(format!(
                    "{what}: a selector can be at most {MAX_SELECTOR_LENGTH} characters."
                ));
            }
            if !selector.is_empty() && !is_plausible_selector(selector) {
                return Err(format!("{what}: \"{selector}\" is not a CSS selector."));
            }
            selectors.push(selector);
        }
        Ok(super::each_once(selectors))
    }
}

/// The settings as they are stored (`checkSessionReplayFrustrationSettings`). `null` clears
/// them: the application is back to the rules every application has.
pub(super) fn checked(value: &Value) -> Checked<Value> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    let settings = Part::read(Some(value), "Frustration signals")?;
    let rage = Part::read(settings.get("rageClick"), "Rage clicks")?;
    let dead = Part::read(settings.get("deadClick"), "Dead clicks")?;
    let error = Part::read(settings.get("errorClick"), "Error clicks")?;
    let refresh = Part::read(settings.get("refreshRage"), "Refresh rage")?;
    let rage_click = json!({
        "isEnabled": rage.switch("isEnabled", "Rage clicks: On")?,
        "clickCount": rage.number(
            "clickCount",
            &RAGE_CLICK_COUNT,
            "Rage clicks: the number of clicks",
        )?,
        "windowMs": rage.number(
            "windowMs",
            &RAGE_CLICK_WINDOW_MS,
            "Rage clicks: the time between clicks in milliseconds",
        )?,
        "radiusPx": rage.number(
            "radiusPx",
            &RAGE_CLICK_RADIUS_PX,
            "Rage clicks: the distance in pixels",
        )?,
        "ignoreSelectors": rage.selectors(
            "ignoreSelectors",
            "Rage clicks: elements to ignore",
        )?,
    });
    let dead_click = json!({
        "isEnabled": dead.switch("isEnabled", "Dead clicks: On")?,
        "timeoutMs": dead.number(
            "timeoutMs",
            &DEAD_CLICK_TIMEOUT_MS,
            "Dead clicks: the wait in milliseconds",
        )?,
        "ignoreSelectors": dead.selectors(
            "ignoreSelectors",
            "Dead clicks: elements to ignore",
        )?,
    });
    let error_click = json!({
        "isEnabled": error.switch("isEnabled", "Error clicks: On")?,
        "windowMs": error.number(
            "windowMs",
            &ERROR_CLICK_WINDOW_MS,
            "Error clicks: the time after a click in milliseconds",
        )?,
    });
    let refresh_rage = json!({
        "isEnabled": refresh.switch("isEnabled", "Refresh rage: On")?,
        "reloadCount": refresh.number(
            "reloadCount",
            &REFRESH_RAGE_RELOADS,
            "Refresh rage: the number of loads",
        )?,
        "windowSeconds": refresh.number(
            "windowSeconds",
            &REFRESH_RAGE_WINDOW_SECONDS,
            "Refresh rage: the time in seconds",
        )?,
    });
    Ok(json!({
        "rageClick": rage_click,
        "deadClick": dead_click,
        "errorClick": error_click,
        "refreshRage": refresh_rage,
        "customSignals": custom_signals(settings.get("customSignals"))?,
    }))
}

/// The application's own signals (`readCustomSignals`). One that came without an id, or with
/// another's, gets one of its own: an alert on a signal finds it by its id after a rename.
fn custom_signals(value: Option<&Value>) -> Checked<Vec<Value>> {
    let entries = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => return Err("Custom signals must be a list.".to_string()),
    };
    if entries.len() > MAX_SIGNALS {
        return Err(format!(
            "An application can have at most {MAX_SIGNALS} signals of its own."
        ));
    }
    let mut names: Vec<String> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    let mut signals = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let number = index + 1;
        let signal = Part::read(Some(entry), &format!("Custom signal {number}"))?;
        let name = signal.text("name");
        if let Some(problem) = name_problem(name) {
            return Err(format!("Custom signal {number}: {problem}"));
        }
        if names.contains(&name.to_lowercase()) {
            return Err(format!(
                "Two custom signals are named \"{name}\". Give each its own name."
            ));
        }
        names.push(name.to_lowercase());
        let trigger = Trigger::read(signal.get("trigger")).ok_or_else(|| {
            format!("Custom signal \"{name}\": choose what it reacts to (click, tap, page, event or error).")
        })?;
        if !signal.get("match").is_some_and(Value::is_string) {
            return Err(format!("Custom signal \"{name}\": enter what it matches."));
        }
        let matched = signal.text("match");
        if let Some(problem) = match_problem(trigger, matched) {
            return Err(format!("Custom signal \"{name}\": {problem}"));
        }
        let mut id = signal.text("id").to_string();
        if id.is_empty() || js::length(&id) > MAX_ID_LENGTH || ids.contains(&id) {
            id = Uuid::new_v4().to_string();
        }
        ids.push(id.clone());
        signals.push(json!({
            "id": id,
            "name": name,
            "trigger": trigger.as_str(),
            "match": matched,
            "isFrustration": signal.switch(
                "isFrustration",
                &format!("Custom signal \"{name}\": Counts as frustration"),
            )?,
            "isEnabled": signal.switch("isEnabled", &format!("Custom signal \"{name}\": On"))?,
        }));
    }
    Ok(signals)
}

/// What is wrong with a signal's name, or nothing (`getSessionReplayCustomSignalNameProblem`).
fn name_problem(name: &str) -> Option<String> {
    if name.is_empty() {
        Some("Give the signal a name.".to_string())
    } else if js::length(name) > MAX_NAME_LENGTH {
        Some(format!(
            "A name can be at most {MAX_NAME_LENGTH} characters."
        ))
    } else if has_control_character(name) {
        Some("A name cannot contain line breaks or control characters.".to_string())
    } else if BUILT_IN_SIGNALS.contains(&name.to_lowercase().as_str()) {
        Some(format!(
            "\"{name}\" is a built-in signal. Give yours its own name."
        ))
    } else {
        None
    }
}

/// What is wrong with what a signal matches, already trimmed, or nothing
/// (`getSessionReplayCustomSignalMatchProblem`).
fn match_problem(trigger: Trigger, text: &str) -> Option<String> {
    match trigger {
        Trigger::Click => click_problem(text),
        Trigger::Tap => tap_problem(text),
        Trigger::Page => page_paths::problem(text),
        Trigger::Event => words_problem(
            text,
            MAX_EVENT_NAME_LENGTH,
            "the event name your code passes to track()",
            "An event name",
        ),
        Trigger::Error => words_problem(
            text,
            MAX_MATCH_LENGTH,
            "the text the error contains",
            "The error text",
        ),
    }
}

fn click_problem(selector: &str) -> Option<String> {
    if selector.is_empty() {
        Some(
            "Enter the CSS selector of the element, such as #pay-button or .checkout-submit."
                .to_string(),
        )
    } else if js::length(selector) > MAX_MATCH_LENGTH {
        Some(format!(
            "A selector can be at most {MAX_MATCH_LENGTH} characters."
        ))
    } else if !is_plausible_selector(selector) {
        Some(format!("\"{selector}\" is not a CSS selector."))
    } else {
        None
    }
}

fn tap_problem(test_id: &str) -> Option<String> {
    if test_id.is_empty() {
        Some("Enter the testID of the view, such as pay-button.".to_string())
    } else if js::length(test_id) > MAX_MATCH_LENGTH {
        Some(format!(
            "A testID can be at most {MAX_MATCH_LENGTH} characters."
        ))
    } else if has_control_character(test_id) {
        Some("A testID cannot contain line breaks or control characters.".to_string())
    } else if test_id
        .find('*')
        .is_some_and(|star| star == 0 || star != test_id.len() - 1)
    {
        Some(
            "Put * only at the end of a testID, after its start, such as product-card-*."
                .to_string(),
        )
    } else {
        None
    }
}

fn words_problem(text: &str, max_length: usize, words: &str, subject: &str) -> Option<String> {
    if text.is_empty() || js::length(text) > max_length {
        return Some(format!("Enter {words}, at most {max_length} characters."));
    }
    has_control_character(text)
        .then(|| format!("{subject} cannot contain line breaks or control characters."))
}

/// Whether a text holds a line break or another control character.
pub(super) fn has_control_character(text: &str) -> bool {
    text.chars().any(|c| c < ' ' || c == '\u{7f}')
}

/// Whether a text could be a CSS selector (`isPlausibleCssSelector`). The server has no page to
/// ask, so this is what a parser would refuse first: brackets and quotes that do not close, a
/// declaration, and a comma or a combinator at either end or next to another.
fn is_plausible_selector(selector: &str) -> bool {
    if selector.is_empty() || has_control_character(selector) {
        return false;
    }
    let joins = |c: char| matches!(c, ',' | '>' | '+' | '~');
    let mut closers: Vec<char> = Vec::new();
    let mut quote: Option<char> = None;
    let mut previous = ',';
    let mut characters = selector.chars();
    while let Some(c) = characters.next() {
        if c == '\\' {
            characters.next();
            previous = 'a';
            continue;
        }
        if quote.is_some() {
            quote = quote.filter(|open| *open != c);
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                previous = 'a';
                continue;
            }
            '{' | '}' | ';' => return false,
            '[' => closers.push(']'),
            '(' => closers.push(')'),
            ']' | ')' => {
                if closers.pop() != Some(c) {
                    return false;
                }
            }
            ' ' => continue,
            _ => {}
        }
        if joins(c) && closers.is_empty() && joins(previous) {
            return false;
        }
        previous = c;
    }
    quote.is_none() && closers.is_empty() && !joins(previous)
}

/// Stored settings with the pages of their page signals put right, and as a save stores them
/// where nothing else is wrong with them. `None` for settings without signals.
pub(super) fn put_right(stored: &Value, unclear: &mut Vec<String>) -> Option<Value> {
    let mut settings = stored.clone();
    for signal in settings.get_mut("customSignals")?.as_array_mut()? {
        if Trigger::read(signal.get("trigger")) != Some(Trigger::Page) {
            continue;
        }
        if let Some(Value::String(path)) = signal.get_mut("match") {
            *path = page_paths::path_put_right(js::trim(path), unclear);
        }
    }
    Some(checked(&settings).unwrap_or(settings))
}
