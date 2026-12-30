//! Every email rolls up in the category Node filed it in, under Node's
//! heading, in Node's order: the Rust table is held to
//! `NotificationEmailRollupCategory.ts` (`ROLLUP_CATEGORY_BY_EVENT_TYPE`,
//! `ROLLUP_CATEGORY_LABEL`, `ROLLUP_CATEGORY_ORDER`), with the event types'
//! words read from `NotificationSettingEventType.ts`. The emails that never
//! roll up are pinned in Rust (`NEVER_ROLLED_UP_EVENT_TYPES`) and checked
//! against `NotificationSettingEventType.ts`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::Utc;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::rollup_category::{
    may_roll_up, rollup_category_for_event, rollup_category_label, rollup_category_rank,
    NEVER_ROLLED_UP_EVENT_TYPES, ROLLUP_CATEGORY_BY_EVENT_TYPE, ROLLUP_CATEGORY_LABEL,
    ROLLUP_CATEGORY_ORDER,
};
use ou_notifications::telephony_config::{record_or_defer_owner_email, EmailRollupDecision};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn node_file(name: &str) -> TestResult<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../packages/Common/Types/NotificationSetting")
        .join(name);
    Ok(std::fs::read_to_string(path)?)
}

/// The part of `text` from `start` up to `end`.
fn between<'a>(text: &'a str, start: &str, end: &str) -> TestResult<&'a str> {
    let from = text.find(start).ok_or_else(|| format!("no {start}"))?;
    let rest = &text[from..];
    let to = rest
        .find(end)
        .ok_or_else(|| format!("no {end} after {start}"))?;
    Ok(&rest[..to])
}

/// Each `NAME = "value"` of an enum's body, the value on the next line or not.
fn enum_values(body: &str) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    let mut rest = body;
    while let Some(eq) = rest.find('=') {
        let name: String = rest[..eq]
            .trim_end()
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let after = rest[eq + 1..].trim_start();
        rest = &rest[eq + 1..];
        let Some(quoted) = after.strip_prefix('"') else {
            continue;
        };
        let Some(close) = quoted.find('"') else {
            break;
        };
        if !name.is_empty() {
            values.insert(name, quoted[..close].to_string());
        }
    }
    values
}

/// The names that follow each `prefix` in `text`, in order.
fn names_after(text: &str, prefix: &str) -> Vec<String> {
    text.match_indices(prefix)
        .map(|(at, _)| {
            text[at + prefix.len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect()
        })
        .collect()
}

struct Node {
    /// `RollupCategory` member name -> stored value.
    categories: BTreeMap<String, String>,
    /// Event type words -> category value, in Node's order.
    table: Vec<(String, String)>,
    /// Category value -> heading.
    labels: BTreeMap<String, String>,
    /// Category values, in order.
    order: Vec<String>,
}

/// The words of each event type, by its member's name.
fn event_words() -> TestResult<BTreeMap<String, String>> {
    let events = node_file("NotificationSettingEventType.ts")?;
    let members = between(&events, "enum NotificationSettingEventType", "\n}")?;
    Ok(enum_values(members))
}

fn node() -> TestResult<Node> {
    let event_words = event_words()?;
    let rollup = node_file("NotificationEmailRollupCategory.ts")?;
    let categories = enum_values(between(&rollup, "export enum RollupCategory", "\n}")?);
    let value_of = |name: &str| -> TestResult<String> {
        Ok(categories
            .get(name)
            .ok_or_else(|| format!("no RollupCategory.{name}"))?
            .clone())
    };

    let table_text = between(
        &rollup,
        "export const ROLLUP_CATEGORY_BY_EVENT_TYPE",
        "\n};",
    )?;
    // Each entry: the event type, then the category after it.
    let mut table = Vec::new();
    for (at, _) in table_text.match_indices("[NotificationSettingEventType.") {
        let entry = &table_text[at..];
        let event = names_after(entry, "[NotificationSettingEventType.")
            .into_iter()
            .next()
            .unwrap_or_default();
        let category = names_after(entry, "RollupCategory.")
            .into_iter()
            .next()
            .ok_or_else(|| format!("no category of {event}"))?;
        let words = event_words
            .get(&event)
            .ok_or_else(|| format!("no NotificationSettingEventType.{event}"))?;
        table.push((words.clone(), value_of(&category)?));
    }

    let labels_text = between(&rollup, "export const ROLLUP_CATEGORY_LABEL", "\n};")?;
    let mut labels = BTreeMap::new();
    for (at, _) in labels_text.match_indices("[RollupCategory.") {
        let entry = &labels_text[at + "[RollupCategory.".len()..];
        let name: String = entry
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        let quoted = entry
            .split_once('"')
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(label, _)| label.to_string())
            .ok_or_else(|| format!("no label of {name}"))?;
        labels.insert(value_of(&name)?, quoted);
    }

    let order_text = between(&rollup, "export const ROLLUP_CATEGORY_ORDER", "];")?;
    let order = names_after(order_text, "RollupCategory.")
        .iter()
        .map(|name| value_of(name))
        .collect::<TestResult<Vec<_>>>()?;

    Ok(Node {
        categories,
        table,
        labels,
        order,
    })
}

#[test]
fn every_event_type_rolls_up_in_the_category_node_filed_it_in() -> TestResult {
    let node = node()?;
    // Node's table is a `Record` over every event type.
    assert_eq!(node.table.len(), 79);
    let ours: Vec<(String, String)> = ROLLUP_CATEGORY_BY_EVENT_TYPE
        .iter()
        .map(|(event, category)| ((*event).to_string(), (*category).to_string()))
        .collect();
    assert_eq!(ours, node.table);
    for (event, category) in &node.table {
        assert_eq!(rollup_category_for_event(event), category, "{event}");
    }
    assert_eq!(rollup_category_for_event("Not an event type"), "other");
    Ok(())
}

#[test]
fn each_category_has_nodes_heading_and_place() -> TestResult {
    let node = node()?;
    assert_eq!(node.categories.len(), 20);
    let labels: BTreeMap<String, String> = ROLLUP_CATEGORY_LABEL
        .iter()
        .map(|(category, label)| ((*category).to_string(), (*label).to_string()))
        .collect();
    assert_eq!(labels, node.labels);
    let order: Vec<String> = ROLLUP_CATEGORY_ORDER
        .iter()
        .map(|category| (*category).to_string())
        .collect();
    assert_eq!(order, node.order);
    assert_eq!(rollup_category_label("security-hunts"), "Security Hunts");
    assert_eq!(
        rollup_category_label("dashboards-and-automation"),
        "Dashboards & Automation"
    );
    assert_eq!(rollup_category_label("no-such-category"), "Other");
    assert!(rollup_category_rank("incidents") < rollup_category_rank("alerts"));
    assert_eq!(
        rollup_category_rank("no-such-category"),
        ROLLUP_CATEGORY_ORDER.len()
    );
    Ok(())
}

/// The emails the words in their names used to file elsewhere.
#[test]
fn the_emails_filed_by_their_words_before_are_filed_as_node_filed_them() {
    for (event, category) in [
        (
            "Send notification when I am added as an owner of a data store",
            "data-security",
        ),
        (
            "Send notification when someone mentions me in a postmortem",
            "incidents",
        ),
        (
            "Send notification when I am added as an owner of an incoming call policy",
            "on-call",
        ),
        (
            "Send notification when a cloud budget that names me or my team passes a threshold",
            "services-and-infrastructure",
        ),
        (
            "Send notification when the API token of an XCP-ng connection reading my pools is about to expire",
            "services-and-infrastructure",
        ),
        (
            "Send the cloud cost reports sent to me or to a team I am on",
            "services-and-infrastructure",
        ),
        (
            "Send notification when a public note I sent for approval is approved or rejected",
            "status-pages",
        ),
        (
            "Send notification when a public note is waiting for my approval",
            "status-pages",
        ),
    ] {
        assert_eq!(rollup_category_for_event(event), category, "{event}");
    }
}

/// The `NotificationSettingEventType` members whose emails must never be rolled up
/// (preserved from the retired `NotificationEmailRollupPolicy.ts` contract).
const PINNED_NEVER_ROLLED_UP_MEMBERS: &[&str] = &[
    "SEND_WHEN_USER_IS_ON_CALL_ROSTER",
    "SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER",
    "SEND_WHEN_USER_IS_NO_LONGER_ACTIVE_ON_ON_CALL_ROSTER",
    "SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS",
    "SEND_WHEN_USER_ON_CALL_SHIFT_IS_REASSIGNED",
    "SEND_INCIDENT_SLA_BREACHED_OWNER_NOTIFICATION",
    "SEND_SECURITY_CASE_TARGET_NOTIFICATION",
    "SEND_SECURITY_CASE_STEP_REGRESSED_NOTIFICATION",
    "SEND_SECURITY_CASE_AI_HANDED_OFF_NOTIFICATION",
    "SEND_PUBLIC_NOTE_APPROVAL_REQUESTED_NOTIFICATION",
    "SEND_CLOUD_COST_REPORT_NOTIFICATION",
];

/// Shrink-only exception list: the only `ON_CALL` enum members allowed to roll up
/// (policy/schedule membership and ownership notices, never pages).
const ROLLUP_ELIGIBLE_ON_CALL_ADMIN_MEMBERS: &[&str] = &[
    "SEND_WHEN_USER_IS_ADDED_TO_ON_CALL_POLICY",
    "SEND_WHEN_USER_IS_REMOVED_FROM_ON_CALL_POLICY",
    "SEND_ON_CALL_POLICY_OWNER_ADDED_NOTIFICATION",
    "SEND_ON_CALL_SCHEDULE_OWNER_ADDED_NOTIFICATION",
];

#[test]
fn what_cannot_wait_is_what_node_never_rolled_up() -> TestResult {
    let event_words = event_words()?;
    assert_eq!(event_words.len(), 79);
    let never = PINNED_NEVER_ROLLED_UP_MEMBERS
        .iter()
        .map(|name| {
            event_words
                .get(*name)
                .ok_or_else(|| format!("no NotificationSettingEventType.{name}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(never.len(), 11);
    assert_eq!(NEVER_ROLLED_UP_EVENT_TYPES, never);
    let mut eligible_count = 0;
    for (member, words) in &event_words {
        let eligible = may_roll_up(words);
        assert_eq!(eligible, !never.contains(&words), "{words}");
        if eligible {
            eligible_count += 1;
            if member.contains("ON_CALL") {
                assert!(
                    ROLLUP_ELIGIBLE_ON_CALL_ADMIN_MEMBERS.contains(&member.as_str()),
                    "unexpected rollup-eligible ON_CALL event {member}"
                );
            }
        }
    }
    assert_eq!(eligible_count, 68);
    assert!(!may_roll_up("Not an event type"));
    Ok(())
}

/// Four emails of a category within half an hour go out one by one, and the next waits for others.
/// What cannot wait goes out at once however many there were, and is none of the four.
#[tokio::test]
async fn what_cannot_wait_is_neither_held_back_nor_counted() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, ada) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1::uuid, 1, 'Shop', $1::uuid::text)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug")
           VALUES ($1::uuid, 1, $1::uuid::text || '@example.com', $1::uuid::text)"#,
    )
    .bind(ada)
    .execute(&pool)
    .await?;
    let (envelope, now) = (EmailEnvelope::default(), Utc::now());
    let is_held_back = |event: &'static str| {
        let (pool, envelope) = (&pool, &envelope);
        async move {
            let address = "ada@example.com";
            let sent =
                record_or_defer_owner_email(pool, project, ada, address, event, envelope, now);
            sent.await == EmailRollupDecision::DeferredToRollup
        }
    };

    // Both are about incidents.
    const CHANGED: &str =
        "Send incident state changed notification when I am the owner of the incident";
    const MISSED: &str = "Send notification when an incident I own misses an SLA deadline";
    for (event, waits) in [
        (CHANGED, false),
        (CHANGED, false),
        (CHANGED, false),
        (MISSED, false),
        (CHANGED, false),
        (MISSED, false),
        (CHANGED, true),
        (MISSED, false),
        (CHANGED, true),
    ] {
        assert_eq!(is_held_back(event).await, waits, "{event}");
    }
    let made_by: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT DISTINCT "createdByActorType" FROM "UserNotificationEmailRollupItem""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(made_by, [Some("System".to_string())]);
    for event in NEVER_ROLLED_UP_EVENT_TYPES {
        for _ in 0..5 {
            assert!(!is_held_back(event).await, "{event}");
        }
    }
    let counted: Vec<String> = sqlx::query_scalar(
        r#"SELECT "eventType" FROM "UserNotificationEmailRollupItem" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(counted, [CHANGED; 6]);
    Ok(())
}
