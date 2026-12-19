//! Every email rolls up in the category Node filed it in, under Node's
//! heading, in Node's order: the Rust table is held to Node's
//! `NotificationEmailRollupCategory.ts` (`ROLLUP_CATEGORY_BY_EVENT_TYPE`,
//! `ROLLUP_CATEGORY_LABEL`, `ROLLUP_CATEGORY_ORDER`), with the event types'
//! words read from `NotificationSettingEventType.ts`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use ou_notifications::rollup_category::{
    rollup_category_for_event, rollup_category_label, rollup_category_rank,
    ROLLUP_CATEGORY_BY_EVENT_TYPE, ROLLUP_CATEGORY_LABEL, ROLLUP_CATEGORY_ORDER,
};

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
    let to = rest.find(end).ok_or_else(|| format!("no {end} after {start}"))?;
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

fn node() -> TestResult<Node> {
    let events = node_file("NotificationSettingEventType.ts")?;
    let event_words = enum_values(between(
        &events,
        "enum NotificationSettingEventType",
        "\n}",
    )?);
    let rollup = node_file("NotificationEmailRollupCategory.ts")?;
    let categories = enum_values(between(
        &rollup,
        "export enum RollupCategory",
        "\n}",
    )?);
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
    assert_eq!(node.table.len(), 78);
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
