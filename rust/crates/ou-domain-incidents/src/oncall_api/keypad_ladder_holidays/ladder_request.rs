//! What a request to save a paging ladder says (`PagingLadder.ts`): whose it is, its steps, and
//! the severities that keep their own rules. What it leaves out has its meaning. What is there and
//! cannot be read is refused, as a ladder is saved over the rules that somebody has. The
//! sentences say what to do: the editor shows them under the ladder.

use super::*;
use crate::live_notifications::PAGE_RULE_TYPES;
use ou_db_pg::relation_id;

/// To how many members one request may apply the default ladder.
const MAX_MEMBERS: usize = 100;
/// The longest that a step may wait, in minutes: a day.
const LONGEST_WAIT: u32 = 24 * 60;
/// Every how many minutes a push step may repeat. 0 is not at all.
const REPEATS: [u32; 8] = [0, 1, 2, 3, 5, 10, 15, 30];

fn refused<T>(sentence: &str) -> Result<T, DomainError> {
    Err(DomainError::BadData(sentence.to_string()))
}

/// What `sent` holds under the first of `names` that is there and not null.
fn held<'a>(sent: &'a Value, names: &[&str]) -> Option<&'a Value> {
    let mut held = names.iter().filter_map(|name| sent.get(name));
    held.find(|value| !value.is_null())
}

/// A whole number of minutes, sent as a number.
fn minutes(value: &Value) -> Option<u32> {
    let whole = ou_wire::whole_number(value.as_number()?)?;
    u32::try_from(whole).ok()
}

/// Whose ladder a request saves: the member it names, or the caller.
pub(super) fn member_named(body: &Value, caller_id: &str) -> Result<String, DomainError> {
    let named = held(body, &["userId"]).filter(|id| id.as_str() != Some(""));
    let Some(named) = named else {
        return Ok(caller_id.to_string());
    };
    parse_uuid(
        &relation_id::read(named).unwrap_or_default(),
        "The member to save a ladder for is not one OneUptime knows. Open their page under Users, then save again.",
    )
}

/// The members to apply the default ladder to, each once, in the order they are named in.
pub(super) fn members_named(body: &Value) -> Result<Vec<String>, DomainError> {
    let named = body.get("userIds").and_then(Value::as_array);
    let Some(named) = named.filter(|named| !named.is_empty()) else {
        return refused(
            "Choose at least one member to apply the default ladder to, then try again.",
        );
    };
    let mut seen = HashSet::new();
    let mut members = Vec::new();
    for member in named {
        let member = parse_uuid(
            &relation_id::read(member).unwrap_or_default(),
            "A member to apply the default ladder to is not one OneUptime knows. Reload the page, then try again.",
        )?;
        if seen.insert(member.clone()) {
            members.push(member);
        }
    }
    if members.len() > MAX_MEMBERS {
        return refused(&format!(
            "Apply the default ladder to at most {MAX_MEMBERS} members at a time. Choose fewer, then try again."
        ));
    }
    Ok(members)
}

/// The steps of the ladder that `body` saves.
pub(super) fn steps_sent(body: &Value) -> Result<Vec<PagingLadderSaveStep>, DomainError> {
    let steps = body.get("steps").and_then(Value::as_array);
    match steps.filter(|steps| !steps.is_empty()) {
        Some(steps) => steps.iter().map(step_sent).collect(),
        None => refused("A ladder needs at least one step. Add a way to reach you, then save."),
    }
}

fn step_sent(sent: &Value) -> Result<PagingLadderSaveStep, DomainError> {
    if !sent.is_object() {
        return refused(
            "Each step of a ladder needs a notification method and a wait. Choose both, then save.",
        );
    }
    let method = held(sent, &["methodColumn", "methodType"]).and_then(Value::as_str);
    let Some(channel) = method.and_then(canonical_page_channel) else {
        return refused("A step names a kind of notification method OneUptime does not know. Choose one of your notification methods, then save.");
    };
    // Without a method, the step is of every one of its kind that they have.
    let method_id = match held(sent, &["methodId"]) {
        None => None,
        Some(Value::String(id)) if id.trim().is_empty() => None,
        Some(id) => match relation_id::read(id) {
            Some(id) => Some(id.trim().to_lowercase()),
            None => return refused("A step has no notification method. Choose one of your notification methods, then save."),
        },
    };
    // Without a wait, it pages at once.
    let wait = held(sent, &["notifyAfterMinutes", "startAfterMinutes"]);
    let wait = wait.map_or(Some(0), minutes);
    let Some(wait) = wait.filter(|wait| *wait <= LONGEST_WAIT) else {
        return refused("A step's wait must be a whole number of minutes from 0 to 1440 (a day). Choose another wait, then save.");
    };
    let level = held(sent, &["pushNotificationLevel"]);
    if level.is_some_and(|level| !matches!(level.as_str(), Some("Critical" | "Standard"))) {
        return refused("A push step must sound as a Critical alert or a Standard notification. Choose one, then save.");
    }
    let repeat = held(sent, &["repeatEveryMinutes"]);
    let every = repeat
        .and_then(minutes)
        .filter(|every| REPEATS.contains(every));
    if repeat.is_some() && every.is_none() {
        return refused("A push step repeats every 1, 2, 3, 5, 10, 15 or 30 minutes, or not at all. Choose one, then save.");
    }
    let is_push = channel == "Push";
    if !is_push && every.is_some_and(|every| every > 0) {
        return refused("Only a push step can repeat until acknowledged. Turn repeating off for the other steps, then save.");
    }
    let level = level.and_then(Value::as_str).filter(|_| is_push);
    Ok(PagingLadderSaveStep {
        start_after_minutes: wait,
        method_type: channel.to_string(),
        method_id,
        push_notification_level: level.map(str::to_string),
        repeat_every_minutes: every.filter(|_| is_push),
    })
}

/// A card of the grid that keeps its own rules, as it is sent.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeptCard {
    rule_type: String,
    severity_id: Value,
}

impl KeptCard {
    fn read(sent: &Value) -> Option<PagingLadderKeepCard> {
        let card = Self::deserialize(sent).ok()?;
        let severity_id = relation_id::read(&card.severity_id)?;
        let severity_id = severity_id.trim().to_lowercase();
        let is_known = PAGE_RULE_TYPES.contains(&card.rule_type.as_str());
        (is_known && is_uuid_text(&severity_id)).then_some(PagingLadderKeepCard {
            rule_type: card.rule_type,
            severity_id,
        })
    }
}

/// The cards that keep their own rules. A ladder is saved over all others, so with one that
/// cannot be read nothing is saved.
pub(super) fn cards_kept(body: &Value) -> Result<Vec<PagingLadderKeepCard>, DomainError> {
    let Some(kept) = held(body, &["keepCards"]) else {
        return Ok(Vec::new());
    };
    let cards = kept.as_array().and_then(|cards| {
        let cards = cards.iter().map(KeptCard::read);
        cards.collect::<Option<Vec<_>>>()
    });
    let Some(cards) = cards else {
        return refused("The severities that keep their own rules were not sent in a way OneUptime can read. Reload the page, then save again.");
    };
    Ok(cards)
}
